// GuestQuartzCore implementation: the guest QuartzCore
// dylib. CALayer state lives in guest objects; every
// mutation mirrors to the host CALayer through the
// IOSGuestLayer* bridge functions so host rendering
// reflects layer paint, clipping, and sublayer order.
//
// Animations apply their final value immediately with
// timing recorded on the animation object; the host
// renders the model value. Frame-accurate animation
// timing is not modeled.
#import "GuestQuartzCore.h"

// --- Host presentation bridge ---------------------------------
//
// Implemented host-side in crates/android-bridge/src/
// guest_quartzcore.rs. Layer kinds: 0 CALayer,
// 1 CAGradientLayer, 2 CAShapeLayer, 3 CATextLayer,
// 4 CATransformLayer, 5 CAScrollLayer, 6 CATiledLayer,
// 7 CAReplicatorLayer, 8 CAEmitterLayer, 9 CAMetalLayer.
// Image kinds match the UIKit bridge: 0 none, 1 symbol,
// 2 named, 3 data token.

void IOSGuestLayerCreated(id layer, NSInteger kind);
void IOSGuestLayerBindView(id layer, id view, NSInteger kind);
void IOSGuestLayerSetFrame(id layer, double x, double y, double width,
                           double height);
void IOSGuestLayerSetBounds(id layer, double x, double y, double width,
                            double height);
void IOSGuestLayerSetPositionAnchor(id layer, double px, double py, double ax,
                                    double ay);
void IOSGuestLayerSetOpacity(id layer, double opacity);
void IOSGuestLayerSetHidden(id layer, NSInteger hidden);
void IOSGuestLayerSetBackground(id layer, double r, double g, double b,
                                double a, NSInteger has);
void IOSGuestLayerSetCorner(id layer, double radius, NSInteger masks,
                            NSInteger maskedCorners);
void IOSGuestLayerSetBorder(id layer, double width, NSInteger has, double r,
                            double g, double b, double a);
void IOSGuestLayerSetShadow(id layer, NSInteger has, double r, double g,
                            double b, double a, double opacity, double ox,
                            double oy, double radius);
void IOSGuestLayerSetContents(id layer, NSInteger kind, const char *name,
                              NSInteger symbolScale, unsigned long token,
                              NSInteger gravity, double pointSize,
                              double weight, double contentsScale);
void IOSGuestLayerAdd(id parent, id child, NSInteger index);
void IOSGuestLayerRemove(id layer);
void IOSGuestLayerSetTransform(id layer, const double *values);
void IOSGuestLayerSetGradient(id layer, const double *colors, NSInteger count,
                              const double *locations, NSInteger type,
                              double sx, double sy, double ex, double ey);
void IOSGuestLayerSetShape(id layer, unsigned long pathToken, NSInteger hasFill,
                           NSInteger hasStroke, double fr, double fg,
                           double fb, double fa, double sr, double sg,
                           double sb, double sa);
void IOSGuestLayerSetShapeProps(id layer, double lineWidth, NSInteger fillRule,
                                NSInteger lineCap, NSInteger lineJoin,
                                double miterLimit, double dashPhase,
                                double strokeStart, double strokeEnd,
                                const double *dash, NSInteger dashCount);
void IOSGuestLayerSetText(id layer, const char *utf8, const char *fontName,
                          NSInteger alignment, NSInteger wrapped, double fontSize,
                          double r, double g, double b, double a);
void IOSGuestLayerSetName(id layer, const char *utf8);
void IOSGuestLayerSetZPosition(id layer, double z);
void IOSGuestLayerSetContentsGeometry(id layer, double rx, double ry, double rw,
                                      double rh, double cx, double cy,
                                      double cw, double ch);
void IOSGuestLayerSetProps(id layer, NSInteger flags, NSInteger edgeMask,
                           double rasterScale, double minBias,
                           NSInteger minFilter, NSInteger magFilter);
void IOSGuestLayerSetMask(id layer, id maskLayer);
void IOSGuestLayerSetShadowPath(id layer, unsigned long pathToken);
NSInteger IOSGuestLayerBeginImage(double width, double height, double scale);
unsigned long IOSGuestLayerEndImage(double scale);
double IOSGuestMediaTime(void);
void IOSGuestDisplayLinkSet(id link, NSInteger paused, NSInteger registered);
void IOSGuestLayerSetFilters(id layer, const char *compositing,
                             const char *const *filters, NSInteger filterCount,
                             const char *const *backgroundFilters,
                             NSInteger backgroundCount);

// CoreGraphics entry points the layer drawing uses. These
// bind to host C functions at load, like any guest import.
CGContextRef UIGraphicsGetCurrentContext(void);

// --- Helpers ---------------------------------------------------

static double gq_clamp01(double value) {
    if (value < 0) {
        return 0;
    }
    if (value > 1) {
        return 1;
    }
    return value;
}

static BOOL gq_rect_equal(CGRect a, CGRect b) {
    return a.origin.x == b.origin.x && a.origin.y == b.origin.y &&
           a.size.width == b.size.width && a.size.height == b.size.height;
}

static BOOL gq_point_equal(CGPoint a, CGPoint b) {
    return a.x == b.x && a.y == b.y;
}

// Split a CGColor (a guest UIColor) into bridge parts.
static void gq_color_parts(CGColorRef color, double *r, double *g, double *b,
                           double *a, NSInteger *has) {
    *r = 0;
    *g = 0;
    *b = 0;
    *a = 0;
    *has = 0;
    UIColor *uiColor = (UIColor *)color;
    if (uiColor && [uiColor getRed:r green:g blue:b alpha:a]) {
        *has = 1;
    }
}

static NSInteger gq_gravity_enum(CALayerContentsGravity gravity) {
    if (!gravity || [gravity isEqualToString:kCAGravityResize]) {
        return 0;
    }
    if ([gravity isEqualToString:kCAGravityResizeAspect]) {
        return 1;
    }
    if ([gravity isEqualToString:kCAGravityResizeAspectFill]) {
        return 2;
    }
    if ([gravity isEqualToString:kCAGravityCenter]) {
        return 3;
    }
    if ([gravity isEqualToString:kCAGravityTop]) {
        return 4;
    }
    if ([gravity isEqualToString:kCAGravityBottom]) {
        return 5;
    }
    if ([gravity isEqualToString:kCAGravityLeft]) {
        return 6;
    }
    if ([gravity isEqualToString:kCAGravityRight]) {
        return 7;
    }
    if ([gravity isEqualToString:kCAGravityTopLeft]) {
        return 8;
    }
    if ([gravity isEqualToString:kCAGravityTopRight]) {
        return 9;
    }
    if ([gravity isEqualToString:kCAGravityBottomLeft]) {
        return 10;
    }
    if ([gravity isEqualToString:kCAGravityBottomRight]) {
        return 11;
    }
    if ([gravity isEqualToString:kCAGravityRedraw]) {
        return 12;
    }
    return 0;
}

static NSInteger gq_filter_enum(CALayerContentsFilter filter) {
    if ([filter isEqualToString:kCAFilterNearest]) {
        return 1;
    }
    if ([filter isEqualToString:kCAFilterTrilinear]) {
        return 2;
    }
    return 0;
}

// --- CATransform3D ---------------------------------------------

CATransform3D CATransform3DMakeTranslation(CGFloat tx, CGFloat ty, CGFloat tz) {
    CATransform3D t = CATransform3DIdentity;
    t.m41 = tx;
    t.m42 = ty;
    t.m43 = tz;
    return t;
}

CATransform3D CATransform3DMakeScale(CGFloat sx, CGFloat sy, CGFloat sz) {
    CATransform3D t = CATransform3DIdentity;
    t.m11 = sx;
    t.m22 = sy;
    t.m33 = sz;
    return t;
}

CATransform3D CATransform3DMakeRotation(CGFloat angle, CGFloat x, CGFloat y, CGFloat z) {
    double length = x * x + y * y + z * z;
    if (length == 0) {
        return CATransform3DIdentity;
    }
    // Normalize without libm: two Newton steps on 1/sqrt
    // are plenty for a rotation axis.
    double inv = 1.0;
    for (int i = 0; i < 8; i++) {
        inv = inv * (1.5 - 0.5 * length * inv * inv);
    }
    x *= inv;
    y *= inv;
    z *= inv;
    // sin/cos by Taylor series after range reduction to
    // [-pi, pi]; the guest dylib links no libm.
    double a = angle;
    const double pi = 3.14159265358979323846;
    while (a > pi) {
        a -= 2 * pi;
    }
    while (a < -pi) {
        a += 2 * pi;
    }
    double s = a, term = a;
    for (int i = 1; i <= 8; i++) {
        term *= -a * a / ((2 * i) * (2 * i + 1));
        s += term;
    }
    double c = 1, cterm = 1;
    for (int i = 1; i <= 8; i++) {
        cterm *= -a * a / ((2 * i - 1) * (2 * i));
        c += cterm;
    }
    double t = 1 - c;
    CATransform3D m = CATransform3DIdentity;
    m.m11 = t * x * x + c;
    m.m12 = t * x * y + s * z;
    m.m13 = t * x * z - s * y;
    m.m21 = t * x * y - s * z;
    m.m22 = t * y * y + c;
    m.m23 = t * y * z + s * x;
    m.m31 = t * x * z + s * y;
    m.m32 = t * y * z - s * x;
    m.m33 = t * z * z + c;
    return m;
}

CATransform3D CATransform3DConcat(CATransform3D a, CATransform3D b) {
    CATransform3D r;
    r.m11 = a.m11 * b.m11 + a.m12 * b.m21 + a.m13 * b.m31 + a.m14 * b.m41;
    r.m12 = a.m11 * b.m12 + a.m12 * b.m22 + a.m13 * b.m32 + a.m14 * b.m42;
    r.m13 = a.m11 * b.m13 + a.m12 * b.m23 + a.m13 * b.m33 + a.m14 * b.m43;
    r.m14 = a.m11 * b.m14 + a.m12 * b.m24 + a.m13 * b.m34 + a.m14 * b.m44;
    r.m21 = a.m21 * b.m11 + a.m22 * b.m21 + a.m23 * b.m31 + a.m24 * b.m41;
    r.m22 = a.m21 * b.m12 + a.m22 * b.m22 + a.m23 * b.m32 + a.m24 * b.m42;
    r.m23 = a.m21 * b.m13 + a.m22 * b.m23 + a.m23 * b.m33 + a.m24 * b.m43;
    r.m24 = a.m21 * b.m14 + a.m22 * b.m24 + a.m23 * b.m34 + a.m24 * b.m44;
    r.m31 = a.m31 * b.m11 + a.m32 * b.m21 + a.m33 * b.m31 + a.m34 * b.m41;
    r.m32 = a.m31 * b.m12 + a.m32 * b.m22 + a.m33 * b.m32 + a.m34 * b.m42;
    r.m33 = a.m31 * b.m13 + a.m32 * b.m23 + a.m33 * b.m33 + a.m34 * b.m43;
    r.m34 = a.m31 * b.m14 + a.m32 * b.m24 + a.m33 * b.m34 + a.m34 * b.m44;
    r.m41 = a.m41 * b.m11 + a.m42 * b.m21 + a.m43 * b.m31 + a.m44 * b.m41;
    r.m42 = a.m41 * b.m12 + a.m42 * b.m22 + a.m43 * b.m32 + a.m44 * b.m42;
    r.m43 = a.m41 * b.m13 + a.m42 * b.m23 + a.m43 * b.m33 + a.m44 * b.m43;
    r.m44 = a.m41 * b.m14 + a.m42 * b.m24 + a.m43 * b.m34 + a.m44 * b.m44;
    return r;
}

CATransform3D CATransform3DTranslate(CATransform3D t, CGFloat tx, CGFloat ty, CGFloat tz) {
    return CATransform3DConcat(CATransform3DMakeTranslation(tx, ty, tz), t);
}

CATransform3D CATransform3DScale(CATransform3D t, CGFloat sx, CGFloat sy, CGFloat sz) {
    return CATransform3DConcat(CATransform3DMakeScale(sx, sy, sz), t);
}

CATransform3D CATransform3DRotate(CATransform3D t, CGFloat angle, CGFloat x, CGFloat y, CGFloat z) {
    return CATransform3DConcat(CATransform3DMakeRotation(angle, x, y, z), t);
}

CATransform3D CATransform3DInvert(CATransform3D t) {
    // General 4x4 inverse by Gauss-Jordan with partial
    // pivoting; singular input returns the input.
    double m[4][8];
    double src[16] = {t.m11, t.m12, t.m13, t.m14, t.m21, t.m22, t.m23, t.m24,
                      t.m31, t.m32, t.m33, t.m34, t.m41, t.m42, t.m43, t.m44};
    for (int row = 0; row < 4; row++) {
        for (int col = 0; col < 4; col++) {
            m[row][col] = src[row * 4 + col];
            m[row][col + 4] = row == col ? 1 : 0;
        }
    }
    for (int col = 0; col < 4; col++) {
        int pivot = col;
        for (int row = col + 1; row < 4; row++) {
            double a = m[row][col] < 0 ? -m[row][col] : m[row][col];
            double b = m[pivot][col] < 0 ? -m[pivot][col] : m[pivot][col];
            if (a > b) {
                pivot = row;
            }
        }
        if (m[pivot][col] == 0) {
            return t;
        }
        if (pivot != col) {
            for (int k = 0; k < 8; k++) {
                double tmp = m[col][k];
                m[col][k] = m[pivot][k];
                m[pivot][k] = tmp;
            }
        }
        double d = m[col][col];
        for (int k = 0; k < 8; k++) {
            m[col][k] /= d;
        }
        for (int row = 0; row < 4; row++) {
            if (row == col) {
                continue;
            }
            double f = m[row][col];
            for (int k = 0; k < 8; k++) {
                m[row][k] -= f * m[col][k];
            }
        }
    }
    CATransform3D r;
    r.m11 = m[0][4]; r.m12 = m[0][5]; r.m13 = m[0][6]; r.m14 = m[0][7];
    r.m21 = m[1][4]; r.m22 = m[1][5]; r.m23 = m[1][6]; r.m24 = m[1][7];
    r.m31 = m[2][4]; r.m32 = m[2][5]; r.m33 = m[2][6]; r.m34 = m[2][7];
    r.m41 = m[3][4]; r.m42 = m[3][5]; r.m43 = m[3][6]; r.m44 = m[3][7];
    return r;
}

BOOL CATransform3DIsIdentity(CATransform3D t) {
    return CATransform3DEqualToTransform(t, CATransform3DIdentity);
}

BOOL CATransform3DIsAffine(CATransform3D t) {
    return t.m13 == 0 && t.m23 == 0 && t.m31 == 0 && t.m32 == 0 &&
           t.m33 == 1 && t.m34 == 0 && t.m43 == 0 && t.m14 == 0 &&
           t.m24 == 0 && t.m44 == 1;
}

BOOL CATransform3DEqualToTransform(CATransform3D a, CATransform3D b) {
    return a.m11 == b.m11 && a.m12 == b.m12 && a.m13 == b.m13 && a.m14 == b.m14 &&
           a.m21 == b.m21 && a.m22 == b.m22 && a.m23 == b.m23 && a.m24 == b.m24 &&
           a.m31 == b.m31 && a.m32 == b.m32 && a.m33 == b.m33 && a.m34 == b.m34 &&
           a.m41 == b.m41 && a.m42 == b.m42 && a.m43 == b.m43 && a.m44 == b.m44;
}

CATransform3D CATransform3DMakeAffineTransform(CGAffineTransform transform) {
    CATransform3D t = CATransform3DIdentity;
    t.m11 = transform.a;
    t.m12 = transform.b;
    t.m21 = transform.c;
    t.m22 = transform.d;
    t.m41 = transform.tx;
    t.m42 = transform.ty;
    return t;
}

CGAffineTransform CATransform3DGetAffineTransform(CATransform3D t) {
    return CGAffineTransformMake(t.m11, t.m12, t.m21, t.m22, t.m41, t.m42);
}

CFTimeInterval CACurrentMediaTime(void) {
    return IOSGuestMediaTime();
}

// --- Constants -------------------------------------------------

CAMediaTimingFillMode const kCAFillModeRemoved = @"removed";
CAMediaTimingFillMode const kCAFillModeForwards = @"forwards";
CAMediaTimingFillMode const kCAFillModeBackwards = @"backwards";
CAMediaTimingFillMode const kCAFillModeBoth = @"both";

CAMediaTimingFunctionName const kCAMediaTimingFunctionLinear = @"linear";
CAMediaTimingFunctionName const kCAMediaTimingFunctionEaseIn = @"easeIn";
CAMediaTimingFunctionName const kCAMediaTimingFunctionEaseOut = @"easeOut";
CAMediaTimingFunctionName const kCAMediaTimingFunctionEaseInEaseOut = @"easeInEaseOut";
CAMediaTimingFunctionName const kCAMediaTimingFunctionDefault = @"default";

CALayerContentsGravity const kCAGravityCenter = @"center";
CALayerContentsGravity const kCAGravityTop = @"top";
CALayerContentsGravity const kCAGravityBottom = @"bottom";
CALayerContentsGravity const kCAGravityLeft = @"left";
CALayerContentsGravity const kCAGravityRight = @"right";
CALayerContentsGravity const kCAGravityTopLeft = @"topLeft";
CALayerContentsGravity const kCAGravityTopRight = @"topRight";
CALayerContentsGravity const kCAGravityBottomLeft = @"bottomLeft";
CALayerContentsGravity const kCAGravityBottomRight = @"bottomRight";
CALayerContentsGravity const kCAGravityResize = @"resize";
CALayerContentsGravity const kCAGravityResizeAspect = @"resizeAspect";
CALayerContentsGravity const kCAGravityResizeAspectFill = @"resizeAspectFill";
CALayerContentsGravity const kCAGravityRedraw = @"redraw";

CALayerContentsFilter const kCAFilterNearest = @"nearest";
CALayerContentsFilter const kCAFilterLinear = @"linear";
CALayerContentsFilter const kCAFilterTrilinear = @"trilinear";

CALayerCornerCurve const kCACornerCurveCircular = @"circular";
CALayerCornerCurve const kCACornerCurveContinuous = @"continuous";

CAGradientLayerType const kCAGradientLayerAxial = @"axial";
CAGradientLayerType const kCAGradientLayerRadial = @"radial";
CAGradientLayerType const kCAGradientLayerConic = @"conic";

CAFillRule const kCAFillRuleNonZero = @"non-zero";
CAFillRule const kCAFillRuleEvenOdd = @"even-odd";

CALineCap const kCALineCapButt = @"butt";
CALineCap const kCALineCapRound = @"round";
CALineCap const kCALineCapSquare = @"square";

CALineJoin const kCALineJoinMiter = @"miter";
CALineJoin const kCALineJoinRound = @"round";
CALineJoin const kCALineJoinBevel = @"bevel";

CAAlignmentMode const kCAAlignmentLeft = @"left";
CAAlignmentMode const kCAAlignmentRight = @"right";
CAAlignmentMode const kCAAlignmentCenter = @"center";
CAAlignmentMode const kCAAlignmentJustified = @"justified";
CAAlignmentMode const kCAAlignmentNatural = @"natural";

CATruncationMode const kCATruncationNone = @"none";
CATruncationMode const kCATruncationStart = @"start";
CATruncationMode const kCATruncationEnd = @"end";
CATruncationMode const kCATruncationMiddle = @"middle";

CAAnimationCalculationMode const kCAAnimationLinear = @"linear";
CAAnimationCalculationMode const kCAAnimationDiscrete = @"discrete";
CAAnimationCalculationMode const kCAAnimationPaced = @"paced";
CAAnimationCalculationMode const kCAAnimationCubic = @"cubic";
CAAnimationCalculationMode const kCAAnimationCubicPaced = @"cubicPaced";

CAAnimationRotationMode const kCAAnimationRotateAuto = @"auto";
CAAnimationRotationMode const kCAAnimationRotateAutoReverse = @"autoReverse";

CATransitionType const kCATransitionFade = @"fade";
CATransitionType const kCATransitionMoveIn = @"moveIn";
CATransitionType const kCATransitionPush = @"push";
CATransitionType const kCATransitionReveal = @"reveal";

CATransitionSubtype const kCATransitionFromRight = @"fromRight";
CATransitionSubtype const kCATransitionFromLeft = @"fromLeft";
CATransitionSubtype const kCATransitionFromTop = @"fromTop";
CATransitionSubtype const kCATransitionFromBottom = @"fromBottom";

NSString *const kCAOnOrderIn = @"onOrderIn";
NSString *const kCAOnOrderOut = @"onOrderOut";
NSString *const kCATransition = @"transition";

CAValueFunctionName const kCAValueFunctionRotateX = @"rotateX";
CAValueFunctionName const kCAValueFunctionRotateY = @"rotateY";
CAValueFunctionName const kCAValueFunctionRotateZ = @"rotateZ";
CAValueFunctionName const kCAValueFunctionScale = @"scale";
CAValueFunctionName const kCAValueFunctionScaleX = @"scaleX";
CAValueFunctionName const kCAValueFunctionScaleY = @"scaleY";
CAValueFunctionName const kCAValueFunctionScaleZ = @"scaleZ";
CAValueFunctionName const kCAValueFunctionTranslate = @"translate";
CAValueFunctionName const kCAValueFunctionTranslateX = @"translateX";
CAValueFunctionName const kCAValueFunctionTranslateY = @"translateY";
CAValueFunctionName const kCAValueFunctionTranslateZ = @"translateZ";

CAScrollMode const kCAScrollBoth = @"both";
CAScrollMode const kCAScrollVertically = @"vertically";
CAScrollMode const kCAScrollHorizontally = @"horizontally";
CAScrollMode const kCAScrollNone = @"none";

// --- CAMediaTimingFunction -------------------------------------

@implementation CAMediaTimingFunction

+ (CAMediaTimingFunction *)functionWithName:(CAMediaTimingFunctionName)name {
    CAMediaTimingFunction *function = [[CAMediaTimingFunction alloc] init];
    function->_name = name;
    // The standard cubic-bezier control points.
    if ([name isEqualToString:kCAMediaTimingFunctionLinear]) {
        function->_points[0] = 0; function->_points[1] = 0;
        function->_points[2] = 1; function->_points[3] = 1;
    } else if ([name isEqualToString:kCAMediaTimingFunctionEaseIn]) {
        function->_points[0] = 0.42f; function->_points[1] = 0;
        function->_points[2] = 1; function->_points[3] = 1;
    } else if ([name isEqualToString:kCAMediaTimingFunctionEaseOut]) {
        function->_points[0] = 0; function->_points[1] = 0;
        function->_points[2] = 0.58f; function->_points[3] = 1;
    } else if ([name isEqualToString:kCAMediaTimingFunctionEaseInEaseOut]) {
        function->_points[0] = 0.42f; function->_points[1] = 0;
        function->_points[2] = 0.58f; function->_points[3] = 1;
    } else {
        function->_points[0] = 0.25f; function->_points[1] = 0.1f;
        function->_points[2] = 0.25f; function->_points[3] = 1;
    }
    return function;
}

+ (CAMediaTimingFunction *)functionWithControlPoints:(float)c1x :(float)c1y
                                                    :(float)c2x :(float)c2y {
    return [[CAMediaTimingFunction alloc] initWithControlPoints:c1x :c1y :c2x :c2y];
}

- (id)initWithControlPoints:(float)c1x :(float)c1y :(float)c2x :(float)c2y {
    self = [super init];
    if (!self) {
        return nil;
    }
    _points[0] = c1x;
    _points[1] = c1y;
    _points[2] = c2x;
    _points[3] = c2y;
    return self;
}

- (void)getControlPointAtIndex:(NSUInteger)index values:(float[2])values {
    if (index == 0) {
        values[0] = 0;
        values[1] = 0;
    } else if (index == 1) {
        values[0] = _points[0];
        values[1] = _points[1];
    } else if (index == 2) {
        values[0] = _points[2];
        values[1] = _points[3];
    } else {
        values[0] = 1;
        values[1] = 1;
    }
}

@end

// --- CAValueFunction -------------------------------------------

@implementation CAValueFunction

+ (CAValueFunction *)functionWithName:(CAValueFunctionName)name {
    CAValueFunction *function = [[CAValueFunction alloc] init];
    function->_name = name;
    return function;
}

- (CAValueFunctionName)name {
    return _name;
}

@end

// --- NSValue CATransform3D -------------------------------------

@implementation NSValue (CATransform3DValue)

+ (NSValue *)valueWithCATransform3D:(CATransform3D)transform {
    return [NSValue valueWithBytes:&transform objCType:@encode(CATransform3D)];
}

- (CATransform3D)CATransform3DValue {
    CATransform3D transform = CATransform3DIdentity;
    [self getValue:&transform];
    return transform;
}

@end

// --- CATransaction ---------------------------------------------
//
// Transactions nest by depth. Property changes apply
// immediately (the host renders model values), so a
// transaction carries timing defaults, the disableActions
// flag, a completion block, and the layers waiting for
// display; commit flushes display and runs the block.

static NSInteger gq_transactionDepth = 0;
static CFTimeInterval gq_transactionDuration = 0.25;
static CAMediaTimingFunction *gq_transactionTiming = nil;
static BOOL gq_transactionDisableActions = NO;
static void (^gq_transactionCompletion)(void) = nil;
static NSMutableDictionary *gq_transactionValues = nil;
static NSMutableArray *gq_pendingDisplayLayers = nil;

static NSMutableArray *gq_pendingDisplay(void) {
    if (!gq_pendingDisplayLayers) {
        gq_pendingDisplayLayers = [[NSMutableArray alloc] init];
    }
    return gq_pendingDisplayLayers;
}

@implementation CATransaction

+ (void)begin {
    gq_transactionDepth++;
}

+ (void)commit {
    if (gq_transactionDepth > 0) {
        gq_transactionDepth--;
    }
    if (gq_transactionDepth == 0) {
        NSMutableArray *pending = gq_pendingDisplay();
        while ([pending count] > 0) {
            CALayer *layer = [pending objectAtIndex:0];
            [pending removeObjectAtIndex:0];
            [layer displayIfNeeded];
        }
        if (gq_transactionCompletion) {
            void (^block)(void) = gq_transactionCompletion;
            gq_transactionCompletion = nil;
            block();
        }
    }
}

+ (void)flush {
    NSMutableArray *pending = gq_pendingDisplay();
    while ([pending count] > 0) {
        CALayer *layer = [pending objectAtIndex:0];
        [pending removeObjectAtIndex:0];
        [layer displayIfNeeded];
    }
}

+ (void)lock {
}

+ (void)unlock {
}

+ (CFTimeInterval)animationDuration {
    return gq_transactionDuration;
}

+ (void)setAnimationDuration:(CFTimeInterval)duration {
    gq_transactionDuration = duration;
}

+ (CAMediaTimingFunction *)animationTimingFunction {
    return gq_transactionTiming;
}

+ (void)setAnimationTimingFunction:(CAMediaTimingFunction *)function {
    gq_transactionTiming = function;
}

+ (BOOL)disableActions {
    return gq_transactionDisableActions;
}

+ (void)setDisableActions:(BOOL)flag {
    gq_transactionDisableActions = flag;
}

+ (void)setCompletionBlock:(void (^)(void))block {
    gq_transactionCompletion = block;
}

+ (void (^)(void))completionBlock {
    return gq_transactionCompletion;
}

+ (id)valueForKey:(NSString *)key {
    if ([key isEqualToString:@"animationDuration"]) {
        return [NSNumber numberWithDouble:gq_transactionDuration];
    }
    if ([key isEqualToString:@"disableActions"]) {
        return [NSNumber numberWithBool:gq_transactionDisableActions];
    }
    return [gq_transactionValues objectForKey:key];
}

+ (void)setValue:(id)value forKey:(NSString *)key {
    if ([key isEqualToString:@"animationDuration"]) {
        gq_transactionDuration = [value doubleValue];
        return;
    }
    if ([key isEqualToString:@"disableActions"]) {
        gq_transactionDisableActions = [value boolValue];
        return;
    }
    if (!gq_transactionValues) {
        gq_transactionValues = [[NSMutableDictionary alloc] init];
    }
    if (value) {
        [gq_transactionValues setObject:value forKey:key];
    } else {
        [gq_transactionValues removeObjectForKey:key];
    }
}

@end

// --- CAAnimation -----------------------------------------------

@implementation CAAnimation

+ (CAAnimation *)animation {
    return [[CAAnimation alloc] init];
}

- (id)init {
    self = [super init];
    if (!self) {
        return nil;
    }
    _duration = 0;
    _beginTime = 0;
    _timeOffset = 0;
    _repeatCount = 0;
    _repeatDuration = 0;
    _speed = 1;
    _autoreverses = NO;
    _fillMode = kCAFillModeRemoved;
    _removedOnCompletion = YES;
    _timingFunction = nil;
    _delegate = nil;
    return self;
}

- (CFTimeInterval)duration {
    return _duration;
}

- (void)setDuration:(CFTimeInterval)duration {
    _duration = duration;
}

- (CFTimeInterval)beginTime {
    return _beginTime;
}

- (void)setBeginTime:(CFTimeInterval)beginTime {
    _beginTime = beginTime;
}

- (CFTimeInterval)timeOffset {
    return _timeOffset;
}

- (void)setTimeOffset:(CFTimeInterval)timeOffset {
    _timeOffset = timeOffset;
}

- (float)repeatCount {
    return _repeatCount;
}

- (void)setRepeatCount:(float)repeatCount {
    _repeatCount = repeatCount;
}

- (CFTimeInterval)repeatDuration {
    return _repeatDuration;
}

- (void)setRepeatDuration:(CFTimeInterval)repeatDuration {
    _repeatDuration = repeatDuration;
}

- (float)speed {
    return _speed;
}

- (void)setSpeed:(float)speed {
    _speed = speed;
}

- (BOOL)autoreverses {
    return _autoreverses;
}

- (void)setAutoreverses:(BOOL)autoreverses {
    _autoreverses = autoreverses;
}

- (CAMediaTimingFillMode)fillMode {
    return _fillMode;
}

- (void)setFillMode:(CAMediaTimingFillMode)fillMode {
    _fillMode = fillMode;
}

- (BOOL)isRemovedOnCompletion {
    return _removedOnCompletion;
}

- (void)setRemovedOnCompletion:(BOOL)removed {
    _removedOnCompletion = removed;
}

- (CAMediaTimingFunction *)timingFunction {
    return _timingFunction;
}

- (void)setTimingFunction:(CAMediaTimingFunction *)function {
    _timingFunction = function;
}

- (id)delegate {
    return _delegate;
}

- (void)setDelegate:(id)delegate {
    _delegate = delegate;
}

- (CAAnimation *)copyWithZone:(void *)zone {
    CAAnimation *copy = [[[self class] alloc] init];
    copy->_duration = _duration;
    copy->_beginTime = _beginTime;
    copy->_timeOffset = _timeOffset;
    copy->_repeatCount = _repeatCount;
    copy->_repeatDuration = _repeatDuration;
    copy->_speed = _speed;
    copy->_autoreverses = _autoreverses;
    copy->_fillMode = _fillMode;
    copy->_removedOnCompletion = _removedOnCompletion;
    copy->_timingFunction = _timingFunction;
    copy->_delegate = _delegate;
    return copy;
}

- (BOOL)shouldArchiveValueForKey:(NSString *)key {
    return NO;
}

@end

@implementation CAPropertyAnimation

+ (CAPropertyAnimation *)animationWithKeyPath:(NSString *)keyPath {
    CAPropertyAnimation *animation = [[[self class] alloc] init];
    animation->_keyPath = keyPath;
    return animation;
}

- (NSString *)keyPath {
    return _keyPath;
}

- (void)setKeyPath:(NSString *)keyPath {
    _keyPath = keyPath;
}

- (BOOL)isAdditive {
    return _additive;
}

- (void)setAdditive:(BOOL)additive {
    _additive = additive;
}

- (BOOL)isCumulative {
    return _cumulative;
}

- (void)setCumulative:(BOOL)cumulative {
    _cumulative = cumulative;
}

- (CAValueFunction *)valueFunction {
    return _valueFunction;
}

- (void)setValueFunction:(CAValueFunction *)function {
    _valueFunction = function;
}

- (CAAnimation *)copyWithZone:(void *)zone {
    CAPropertyAnimation *copy = (CAPropertyAnimation *)[super copyWithZone:zone];
    copy->_keyPath = _keyPath;
    copy->_additive = _additive;
    copy->_cumulative = _cumulative;
    copy->_valueFunction = _valueFunction;
    return copy;
}

@end

@implementation CABasicAnimation

- (id)fromValue {
    return _fromValue;
}

- (void)setFromValue:(id)value {
    _fromValue = value;
}

- (id)toValue {
    return _toValue;
}

- (void)setToValue:(id)value {
    _toValue = value;
}

- (id)byValue {
    return _byValue;
}

- (void)setByValue:(id)value {
    _byValue = value;
}

- (CAAnimation *)copyWithZone:(void *)zone {
    CABasicAnimation *copy = (CABasicAnimation *)[super copyWithZone:zone];
    copy->_fromValue = _fromValue;
    copy->_toValue = _toValue;
    copy->_byValue = _byValue;
    return copy;
}

@end

@implementation CASpringAnimation

- (id)init {
    self = [super init];
    if (!self) {
        return nil;
    }
    _mass = 1;
    _stiffness = 100;
    _damping = 10;
    _initialVelocity = 0;
    return self;
}

- (CGFloat)mass {
    return _mass;
}

- (void)setMass:(CGFloat)mass {
    _mass = mass;
}

- (CGFloat)stiffness {
    return _stiffness;
}

- (void)setStiffness:(CGFloat)stiffness {
    _stiffness = stiffness;
}

- (CGFloat)damping {
    return _damping;
}

- (void)setDamping:(CGFloat)damping {
    _damping = damping;
}

- (CGFloat)initialVelocity {
    return _initialVelocity;
}

- (void)setInitialVelocity:(CGFloat)velocity {
    _initialVelocity = velocity;
}

- (CFTimeInterval)settlingDuration {
    // Damped-oscillator settle estimate: the envelope
    // decays as exp(-zeta*omega*t); report the time to
    // 0.1% of the initial displacement.
    if (_mass <= 0 || _stiffness <= 0 || _damping <= 0) {
        return 0;
    }
    double omega = _stiffness / _mass;
    // sqrt by Newton iteration (no libm in the guest).
    double root = omega > 1 ? omega : 1;
    for (int i = 0; i < 12; i++) {
        root = 0.5 * (root + omega / root);
    }
    double zeta = _damping / (2 * _mass * root);
    if (zeta <= 0) {
        return 0;
    }
    // ln(1000) ~ 6.9.
    return 6.9 / (zeta * root);
}

- (CAAnimation *)copyWithZone:(void *)zone {
    CASpringAnimation *copy = (CASpringAnimation *)[super copyWithZone:zone];
    copy->_mass = _mass;
    copy->_stiffness = _stiffness;
    copy->_damping = _damping;
    copy->_initialVelocity = _initialVelocity;
    return copy;
}

@end

@implementation CAKeyframeAnimation

- (id)init {
    self = [super init];
    if (!self) {
        return nil;
    }
    _calculationMode = kCAAnimationLinear;
    return self;
}

- (NSArray *)values {
    return _values;
}

- (void)setValues:(NSArray *)values {
    _values = values;
}

- (CGPathRef)path {
    return _path;
}

- (void)setPath:(CGPathRef)path {
    _path = CGPathRetain(path);
}

- (NSArray *)keyTimes {
    return _keyTimes;
}

- (void)setKeyTimes:(NSArray *)keyTimes {
    _keyTimes = keyTimes;
}

- (NSArray *)timingFunctions {
    return _timingFunctions;
}

- (void)setTimingFunctions:(NSArray *)functions {
    _timingFunctions = functions;
}

- (CAAnimationCalculationMode)calculationMode {
    return _calculationMode;
}

- (void)setCalculationMode:(CAAnimationCalculationMode)mode {
    _calculationMode = mode;
}

- (NSArray *)tensionValues {
    return _tensionValues;
}

- (void)setTensionValues:(NSArray *)values {
    _tensionValues = values;
}

- (NSArray *)continuityValues {
    return _continuityValues;
}

- (void)setContinuityValues:(NSArray *)values {
    _continuityValues = values;
}

- (NSArray *)biasValues {
    return _biasValues;
}

- (void)setBiasValues:(NSArray *)values {
    _biasValues = values;
}

- (CAAnimationRotationMode)rotationMode {
    return _rotationMode;
}

- (void)setRotationMode:(CAAnimationRotationMode)mode {
    _rotationMode = mode;
}

- (CAAnimation *)copyWithZone:(void *)zone {
    CAKeyframeAnimation *copy = (CAKeyframeAnimation *)[super copyWithZone:zone];
    copy->_values = _values;
    copy->_path = CGPathRetain(_path);
    copy->_keyTimes = _keyTimes;
    copy->_timingFunctions = _timingFunctions;
    copy->_calculationMode = _calculationMode;
    copy->_tensionValues = _tensionValues;
    copy->_continuityValues = _continuityValues;
    copy->_biasValues = _biasValues;
    copy->_rotationMode = _rotationMode;
    return copy;
}

@end

@implementation CAAnimationGroup

- (NSArray *)animations {
    return _animations;
}

- (void)setAnimations:(NSArray *)animations {
    _animations = animations;
}

- (CAAnimation *)copyWithZone:(void *)zone {
    CAAnimationGroup *copy = (CAAnimationGroup *)[super copyWithZone:zone];
    copy->_animations = _animations;
    return copy;
}

@end

@implementation CATransition

- (id)init {
    self = [super init];
    if (!self) {
        return nil;
    }
    _type = kCATransitionFade;
    _startProgress = 0;
    _endProgress = 1;
    return self;
}

- (CATransitionType)type {
    return _type;
}

- (void)setType:(CATransitionType)type {
    _type = type;
}

- (CATransitionSubtype)subtype {
    return _subtype;
}

- (void)setSubtype:(CATransitionSubtype)subtype {
    _subtype = subtype;
}

- (float)startProgress {
    return _startProgress;
}

- (void)setStartProgress:(float)progress {
    _startProgress = progress;
}

- (float)endProgress {
    return _endProgress;
}

- (void)setEndProgress:(float)progress {
    _endProgress = progress;
}

- (id)filter {
    return _filter;
}

- (void)setFilter:(id)filter {
    _filter = filter;
}

- (CAAnimation *)copyWithZone:(void *)zone {
    CATransition *copy = (CATransition *)[super copyWithZone:zone];
    copy->_type = _type;
    copy->_subtype = _subtype;
    copy->_startProgress = _startProgress;
    copy->_endProgress = _endProgress;
    copy->_filter = _filter;
    return copy;
}

@end

// --- CALayer ---------------------------------------------------
//
// Geometry follows the real model: bounds (origin and
// size), position, and anchorPoint are stored; frame is
// derived (origin = position - anchor * bounds size).
// A view-bound layer reads frame/bounds/opacity/hidden/
// backgroundColor from its view and forwards writes to
// the view setters, so view and layer state never
// diverge; layer-only properties bridge directly.

@interface CALayer (GQInternal)
- (NSInteger)gu_kind;
- (void)gu_bridgeCorner;
- (void)gu_bridgeBorder;
- (void)gu_bridgeShadow;
- (void)gu_bridgeContents;
- (void)gu_bridgeProps;
- (void)gu_bridgeFilters;
- (void)gu_bridgeTransform;
- (void)gu_syncMaskIfNeeded;
- (void)gu_applyAnimation:(CAAnimation *)animation;
- (void)gu_applyValue:(id)value forKeyPath:(NSString *)keyPath;
- (id)gu_valueForKeyPath:(NSString *)keyPath;
@end

@implementation CALayer

+ (CALayer *)layer {
    return [[self alloc] init];
}

- (NSInteger)gu_kind {
    return 0;
}

- (id)init {
    self = [super init];
    if (!self) {
        return nil;
    }
    _kind = [self gu_kind];
    _bounds = CGRectMake(0, 0, 0, 0);
    _position = CGPointMake(0, 0);
    _zPosition = 0;
    _anchorPoint = CGPointMake(0.5, 0.5);
    _anchorPointZ = 0;
    _transform = CATransform3DIdentity;
    _sublayerTransform = CATransform3DIdentity;
    _hidden = NO;
    _doubleSided = YES;
    _geometryFlipped = NO;
    _superlayer = nil;
    _sublayers = [[NSMutableArray alloc] init];
    _mask = nil;
    _masksToBounds = NO;
    _contents = nil;
    _contentsRect = CGRectMake(0, 0, 1, 1);
    _contentsGravity = kCAGravityResize;
    _contentsScale = 1;
    _contentsCenter = CGRectMake(0.5, 0.5, 0, 0);
    _minificationFilter = kCAFilterLinear;
    _magnificationFilter = kCAFilterLinear;
    _minificationFilterBias = 0;
    _opaque = NO;
    _needsDisplayOnBoundsChange = NO;
    _drawsAsynchronously = NO;
    _edgeAntialiasingMask = 0;
    _allowsEdgeAntialiasing = NO;
    _backgroundColor = nil;
    _cornerRadius = 0;
    _maskedCorners = 0xF;
    _cornerCurve = kCACornerCurveCircular;
    _borderWidth = 0;
    _borderColor = nil;
    _opacity = 1;
    _allowsGroupOpacity = YES;
    _compositingFilter = nil;
    _filters = nil;
    _backgroundFilters = nil;
    _shouldRasterize = NO;
    _rasterizationScale = 1;
    _shadowColor = nil;
    _shadowOpacity = 0;
    _shadowOffset = CGSizeMake(0, -3);
    _shadowRadius = 3;
    _shadowPath = nil;
    _actions = nil;
    _name = nil;
    _delegate = nil;
    _style = nil;
    _animations = [[NSMutableDictionary alloc] init];
    _animationOrder = [[NSMutableArray alloc] init];
    _needsDisplay = NO;
    _needsLayout = NO;
    _view = nil;
    _maskOf = nil;
    _modelLayer = nil;
    IOSGuestLayerCreated(self, _kind);
    return self;
}

- (id)initWithLayer:(CALayer *)layer {
    self = [super init];
    if (!self) {
        return nil;
    }
    _kind = layer->_kind;
    _bounds = layer->_bounds;
    _position = layer->_position;
    _zPosition = layer->_zPosition;
    _anchorPoint = layer->_anchorPoint;
    _anchorPointZ = layer->_anchorPointZ;
    _transform = layer->_transform;
    _sublayerTransform = layer->_sublayerTransform;
    _hidden = layer->_hidden;
    _doubleSided = layer->_doubleSided;
    _geometryFlipped = layer->_geometryFlipped;
    _superlayer = nil;
    _sublayers = [[NSMutableArray alloc] init];
    _mask = layer->_mask;
    _masksToBounds = layer->_masksToBounds;
    _contents = layer->_contents;
    _contentsRect = layer->_contentsRect;
    _contentsGravity = layer->_contentsGravity;
    _contentsScale = layer->_contentsScale;
    _contentsCenter = layer->_contentsCenter;
    _minificationFilter = layer->_minificationFilter;
    _magnificationFilter = layer->_magnificationFilter;
    _minificationFilterBias = layer->_minificationFilterBias;
    _opaque = layer->_opaque;
    _needsDisplayOnBoundsChange = layer->_needsDisplayOnBoundsChange;
    _drawsAsynchronously = layer->_drawsAsynchronously;
    _edgeAntialiasingMask = layer->_edgeAntialiasingMask;
    _allowsEdgeAntialiasing = layer->_allowsEdgeAntialiasing;
    _backgroundColor = layer->_backgroundColor;
    _cornerRadius = layer->_cornerRadius;
    _maskedCorners = layer->_maskedCorners;
    _cornerCurve = layer->_cornerCurve;
    _borderWidth = layer->_borderWidth;
    _borderColor = layer->_borderColor;
    _opacity = layer->_opacity;
    _allowsGroupOpacity = layer->_allowsGroupOpacity;
    _compositingFilter = layer->_compositingFilter;
    _filters = layer->_filters;
    _backgroundFilters = layer->_backgroundFilters;
    _shouldRasterize = layer->_shouldRasterize;
    _rasterizationScale = layer->_rasterizationScale;
    _shadowColor = layer->_shadowColor;
    _shadowOpacity = layer->_shadowOpacity;
    _shadowOffset = layer->_shadowOffset;
    _shadowRadius = layer->_shadowRadius;
    _shadowPath = layer->_shadowPath;
    _actions = layer->_actions;
    _name = layer->_name;
    _delegate = layer->_delegate;
    _style = layer->_style;
    _animations = [[NSMutableDictionary alloc] init];
    _animationOrder = [[NSMutableArray alloc] init];
    _needsDisplay = NO;
    _needsLayout = NO;
    _view = nil;
    _maskOf = nil;
    _modelLayer = layer;
    IOSGuestLayerCreated(self, _kind);
    [self setFrame:[layer frame]];
    [self gu_bridgeCorner];
    [self gu_bridgeBorder];
    [self gu_bridgeShadow];
    [self gu_bridgeContents];
    [self gu_bridgeProps];
    [self gu_bridgeTransform];
    IOSGuestLayerSetZPosition(self, _zPosition);
    IOSGuestLayerSetContentsGeometry(self, _contentsRect.origin.x,
                                     _contentsRect.origin.y,
                                     _contentsRect.size.width,
                                     _contentsRect.size.height,
                                     _contentsCenter.origin.x,
                                     _contentsCenter.origin.y,
                                     _contentsCenter.size.width,
                                     _contentsCenter.size.height);
    return self;
}

+ (id)defaultValueForKey:(NSString *)key {
    if ([key isEqualToString:@"opacity"] ||
        [key isEqualToString:@"contentsScale"] ||
        [key isEqualToString:@"rasterizationScale"]) {
        return [NSNumber numberWithFloat:1];
    }
    if ([key isEqualToString:@"anchorPoint"]) {
        return [NSValue valueWithCGPoint:CGPointMake(0.5, 0.5)];
    }
    if ([key isEqualToString:@"transform"] ||
        [key isEqualToString:@"sublayerTransform"]) {
        return [NSValue valueWithCATransform3D:CATransform3DIdentity];
    }
    if ([key isEqualToString:@"shadowOffset"]) {
        return [NSValue valueWithCGSize:CGSizeMake(0, -3)];
    }
    if ([key isEqualToString:@"shadowRadius"]) {
        return [NSNumber numberWithDouble:3];
    }
    if ([key isEqualToString:@"maskedCorners"]) {
        return [NSNumber numberWithInteger:0xF];
    }
    if ([key isEqualToString:@"allowsGroupOpacity"] ||
        [key isEqualToString:@"doubleSided"]) {
        return [NSNumber numberWithBool:YES];
    }
    return nil;
}

// --- Geometry --------------------------------------------------

- (CGRect)bounds {
    if (_view) {
        return [_view bounds];
    }
    return _bounds;
}

- (void)setBounds:(CGRect)bounds {
    if (_view) {
        [_view setBounds:bounds];
        if (_needsDisplayOnBoundsChange) {
            [self setNeedsDisplay];
        }
        [self gu_syncMaskIfNeeded];
        return;
    }
    BOOL sizeChanged = _bounds.size.width != bounds.size.width ||
                       _bounds.size.height != bounds.size.height;
    _bounds = bounds;
    IOSGuestLayerSetBounds(self, bounds.origin.x, bounds.origin.y,
                           bounds.size.width, bounds.size.height);
    if (sizeChanged && _needsDisplayOnBoundsChange) {
        [self setNeedsDisplay];
    }
    [self gu_syncMaskIfNeeded];
}

- (CGPoint)position {
    if (_view) {
        CGRect frame = [_view frame];
        return CGPointMake(frame.origin.x + _anchorPoint.x * frame.size.width,
                           frame.origin.y + _anchorPoint.y * frame.size.height);
    }
    return _position;
}

- (void)setPosition:(CGPoint)position {
    if (_view) {
        CGRect frame = [_view frame];
        frame.origin = CGPointMake(position.x - _anchorPoint.x * frame.size.width,
                                   position.y - _anchorPoint.y * frame.size.height);
        [_view setFrame:frame];
        IOSGuestLayerSetPositionAnchor(self, position.x, position.y,
                                       _anchorPoint.x, _anchorPoint.y);
        return;
    }
    _position = position;
    IOSGuestLayerSetPositionAnchor(self, position.x, position.y,
                                   _anchorPoint.x, _anchorPoint.y);
    [self gu_syncMaskIfNeeded];
}

- (CGFloat)zPosition {
    return _zPosition;
}

- (void)setZPosition:(CGFloat)zPosition {
    _zPosition = zPosition;
    IOSGuestLayerSetZPosition(self, zPosition);
}

- (CGPoint)anchorPoint {
    return _anchorPoint;
}

- (void)setAnchorPoint:(CGPoint)anchorPoint {
    CGPoint position = [self position];
    _anchorPoint = anchorPoint;
    if (_view) {
        CGRect frame = [_view frame];
        frame.origin = CGPointMake(position.x - anchorPoint.x * frame.size.width,
                                   position.y - anchorPoint.y * frame.size.height);
        [_view setFrame:frame];
        IOSGuestLayerSetPositionAnchor(self, position.x, position.y,
                                       anchorPoint.x, anchorPoint.y);
        return;
    }
    IOSGuestLayerSetPositionAnchor(self, position.x, position.y,
                                   anchorPoint.x, anchorPoint.y);
}

- (CGFloat)anchorPointZ {
    return _anchorPointZ;
}

- (void)setAnchorPointZ:(CGFloat)z {
    _anchorPointZ = z;
}

- (CGRect)frame {
    if (_view) {
        return [_view frame];
    }
    return CGRectMake(_position.x - _anchorPoint.x * _bounds.size.width,
                      _position.y - _anchorPoint.y * _bounds.size.height,
                      _bounds.size.width, _bounds.size.height);
}

- (void)setFrame:(CGRect)frame {
    if (_view) {
        [_view setFrame:frame];
        CGPoint position = [self position];
        IOSGuestLayerSetPositionAnchor(self, position.x, position.y,
                                       _anchorPoint.x, _anchorPoint.y);
        return;
    }
    BOOL sizeChanged = _bounds.size.width != frame.size.width ||
                       _bounds.size.height != frame.size.height;
    _bounds.size = frame.size;
    _position = CGPointMake(frame.origin.x + _anchorPoint.x * frame.size.width,
                            frame.origin.y + _anchorPoint.y * frame.size.height);
    IOSGuestLayerSetFrame(self, frame.origin.x, frame.origin.y,
                          frame.size.width, frame.size.height);
    IOSGuestLayerSetPositionAnchor(self, _position.x, _position.y,
                                   _anchorPoint.x, _anchorPoint.y);
    if (sizeChanged && _needsDisplayOnBoundsChange) {
        [self setNeedsDisplay];
    }
    [self gu_syncMaskIfNeeded];
}

- (CATransform3D)transform {
    return _transform;
}

- (void)setTransform:(CATransform3D)transform {
    _transform = transform;
    [self gu_bridgeTransform];
    if (_view) {
        _syncingTransform = YES;
        [_view setTransform:CATransform3DGetAffineTransform(transform)];
        _syncingTransform = NO;
    }
}

- (CGAffineTransform)affineTransform {
    return CATransform3DGetAffineTransform(_transform);
}

- (void)setAffineTransform:(CGAffineTransform)transform {
    [self setTransform:CATransform3DMakeAffineTransform(transform)];
}

- (void)gu_bridgeTransform {
    double values[16] = {_transform.m11, _transform.m12, _transform.m13,
                         _transform.m14, _transform.m21, _transform.m22,
                         _transform.m23, _transform.m24, _transform.m31,
                         _transform.m32, _transform.m33, _transform.m34,
                         _transform.m41, _transform.m42, _transform.m43,
                         _transform.m44};
    IOSGuestLayerSetTransform(self, values);
}

- (CATransform3D)sublayerTransform {
    return _sublayerTransform;
}

- (void)setSublayerTransform:(CATransform3D)transform {
    // Stored for readback; host rendering applies each
    // sublayer's own transform only.
    _sublayerTransform = transform;
}

// --- Visibility ------------------------------------------------

- (BOOL)isHidden {
    if (_view) {
        return [_view isHidden];
    }
    return _hidden;
}

- (void)setHidden:(BOOL)hidden {
    if (_view) {
        [_view setHidden:hidden];
        return;
    }
    _hidden = hidden;
    IOSGuestLayerSetHidden(self, hidden ? 1 : 0);
}

- (BOOL)isDoubleSided {
    return _doubleSided;
}

- (void)setDoubleSided:(BOOL)doubleSided {
    _doubleSided = doubleSided;
}

- (BOOL)isGeometryFlipped {
    return _geometryFlipped;
}

- (void)setGeometryFlipped:(BOOL)flipped {
    _geometryFlipped = flipped;
}

- (float)opacity {
    if (_view) {
        return (float)[_view alpha];
    }
    return _opacity;
}

- (void)setOpacity:(float)opacity {
    if (_view) {
        [_view setAlpha:opacity];
        return;
    }
    _opacity = (float)gq_clamp01(opacity);
    IOSGuestLayerSetOpacity(self, _opacity);
}

// --- Tree ------------------------------------------------------

- (CALayer *)superlayer {
    return _superlayer;
}

- (NSArray *)sublayers {
    return [NSArray arrayWithArray:_sublayers];
}

- (void)setSublayers:(NSArray *)sublayers {
    while ([_sublayers count] > 0) {
        [[_sublayers objectAtIndex:0] removeFromSuperlayer];
    }
    for (NSUInteger i = 0; i < [sublayers count]; i++) {
        [self addSublayer:[sublayers objectAtIndex:i]];
    }
}

- (void)addSublayer:(CALayer *)layer {
    [self insertSublayer:layer atIndex:(unsigned int)[_sublayers count]];
}

- (void)insertSublayer:(CALayer *)layer atIndex:(unsigned int)index {
    if (!layer || layer == self) {
        return;
    }
    if (layer->_view) {
        // A view's layer joins another view's layer tree
        // by reparenting the view.
        if (_view && layer->_view != _view) {
            [_view addSubview:layer->_view];
            return;
        }
        if (_view) {
            return;
        }
        return;
    }
    [layer removeFromSuperlayer];
    if (index > [_sublayers count]) {
        index = (unsigned int)[_sublayers count];
    }
    [_sublayers insertObject:layer atIndex:index];
    layer->_superlayer = self;
    IOSGuestLayerAdd(self, layer, (NSInteger)index);
}

- (void)insertSublayer:(CALayer *)layer below:(CALayer *)sibling {
    NSUInteger index = [_sublayers indexOfObject:sibling];
    if (index == NSNotFound) {
        [self addSublayer:layer];
        return;
    }
    [self insertSublayer:layer atIndex:(unsigned int)index];
}

- (void)insertSublayer:(CALayer *)layer above:(CALayer *)sibling {
    NSUInteger index = [_sublayers indexOfObject:sibling];
    if (index == NSNotFound) {
        [self addSublayer:layer];
        return;
    }
    [self insertSublayer:layer atIndex:(unsigned int)(index + 1)];
}

- (void)replaceSublayer:(CALayer *)oldLayer with:(CALayer *)newLayer {
    NSUInteger index = [_sublayers indexOfObject:oldLayer];
    if (index == NSNotFound) {
        return;
    }
    [oldLayer removeFromSuperlayer];
    [self insertSublayer:newLayer atIndex:(unsigned int)index];
}

- (void)removeFromSuperlayer {
    if (!_superlayer) {
        return;
    }
    CALayer *parent = _superlayer;
    _superlayer = nil;
    [parent->_sublayers removeObject:self];
    IOSGuestLayerRemove(self);
}

// --- Mask --------------------------------------------------------

- (CALayer *)mask {
    return _mask;
}

- (void)setMask:(CALayer *)mask {
    if (_mask) {
        _mask->_maskOf = nil;
    }
    _mask = mask;
    if (mask) {
        mask->_maskOf = self;
    }
    IOSGuestLayerSetMask(self, mask);
}

- (void)gu_syncMaskIfNeeded {
    if (_maskOf) {
        IOSGuestLayerSetMask(_maskOf, self);
    }
}

- (BOOL)masksToBounds {
    return _masksToBounds;
}

- (void)setMasksToBounds:(BOOL)masks {
    _masksToBounds = masks;
    if (_view) {
        _view->_clipsToBounds = masks;
    }
    [self gu_bridgeCorner];
}

// --- Paint -----------------------------------------------------

- (void)gu_bridgeCorner {
    IOSGuestLayerSetCorner(self, _cornerRadius, _masksToBounds ? 1 : 0,
                           (NSInteger)_maskedCorners);
}

- (CGColorRef)backgroundColor {
    if (_view) {
        return [[_view backgroundColor] CGColor];
    }
    return _backgroundColor;
}

- (void)setBackgroundColor:(CGColorRef)color {
    if (_view) {
        [_view setBackgroundColor:[UIColor colorWithCGColor:color]];
        return;
    }
    _backgroundColor = color;
    double r, g, b, a;
    NSInteger has;
    gq_color_parts(color, &r, &g, &b, &a, &has);
    IOSGuestLayerSetBackground(self, r, g, b, a, has);
}

- (CGFloat)cornerRadius {
    return _cornerRadius;
}

- (void)setCornerRadius:(CGFloat)radius {
    _cornerRadius = radius < 0 ? 0 : radius;
    [self gu_bridgeCorner];
    [self gu_syncMaskIfNeeded];
}

- (CACornerMask)maskedCorners {
    return _maskedCorners;
}

- (void)setMaskedCorners:(CACornerMask)mask {
    _maskedCorners = mask;
    [self gu_bridgeCorner];
    [self gu_syncMaskIfNeeded];
}

- (CALayerCornerCurve)cornerCurve {
    return _cornerCurve;
}

- (void)setCornerCurve:(CALayerCornerCurve)curve {
    _cornerCurve = curve;
}

- (void)gu_bridgeBorder {
    double r, g, b, a;
    NSInteger has;
    gq_color_parts(_borderColor, &r, &g, &b, &a, &has);
    IOSGuestLayerSetBorder(self, _borderWidth, has, r, g, b, a);
}

- (CGFloat)borderWidth {
    return _borderWidth;
}

- (void)setBorderWidth:(CGFloat)width {
    _borderWidth = width < 0 ? 0 : width;
    [self gu_bridgeBorder];
}

- (CGColorRef)borderColor {
    return _borderColor;
}

- (void)setBorderColor:(CGColorRef)color {
    _borderColor = color;
    [self gu_bridgeBorder];
}

- (void)gu_bridgeShadow {
    double r, g, b, a;
    NSInteger has;
    gq_color_parts(_shadowColor, &r, &g, &b, &a, &has);
    IOSGuestLayerSetShadow(self, has, r, g, b, a, _shadowOpacity,
                           _shadowOffset.width, _shadowOffset.height,
                           _shadowRadius);
}

- (CGColorRef)shadowColor {
    return _shadowColor;
}

- (void)setShadowColor:(CGColorRef)color {
    _shadowColor = color;
    [self gu_bridgeShadow];
}

- (float)shadowOpacity {
    return _shadowOpacity;
}

- (void)setShadowOpacity:(float)opacity {
    _shadowOpacity = (float)gq_clamp01(opacity);
    [self gu_bridgeShadow];
}

- (CGSize)shadowOffset {
    return _shadowOffset;
}

- (void)setShadowOffset:(CGSize)offset {
    _shadowOffset = offset;
    [self gu_bridgeShadow];
}

- (CGFloat)shadowRadius {
    return _shadowRadius;
}

- (void)setShadowRadius:(CGFloat)radius {
    _shadowRadius = radius < 0 ? 0 : radius;
    [self gu_bridgeShadow];
}

- (CGPathRef)shadowPath {
    return _shadowPath;
}

- (void)setShadowPath:(CGPathRef)path {
    _shadowPath = CGPathRetain(path);
    IOSGuestLayerSetShadowPath(self, (unsigned long)path);
}

// --- Contents ----------------------------------------------------

- (void)gu_bridgeContents {
    UIImage *image = nil;
    if (_contents && [_contents isKindOfClass:[UIImage class]]) {
        image = (UIImage *)_contents;
    }
    if (!image) {
        IOSGuestLayerSetContents(self, 0, "", 0, 0,
                                 gq_gravity_enum(_contentsGravity), 17, 0,
                                 _contentsScale);
        return;
    }
    IOSGuestLayerSetContents(self, image->_kind,
                             [image->_name UTF8String], image->_symbolScale,
                             image->_hostToken,
                             gq_gravity_enum(_contentsGravity),
                             image->_pointSize, image->_weight,
                             _contentsScale);
}

- (id)contents {
    return _contents;
}

- (void)setContents:(id)contents {
    _contents = contents;
    [self gu_bridgeContents];
}

- (CGRect)contentsRect {
    return _contentsRect;
}

- (void)setContentsRect:(CGRect)rect {
    _contentsRect = rect;
    IOSGuestLayerSetContentsGeometry(self, rect.origin.x, rect.origin.y,
                                     rect.size.width, rect.size.height,
                                     _contentsCenter.origin.x,
                                     _contentsCenter.origin.y,
                                     _contentsCenter.size.width,
                                     _contentsCenter.size.height);
}

- (CALayerContentsGravity)contentsGravity {
    return _contentsGravity;
}

- (void)setContentsGravity:(CALayerContentsGravity)gravity {
    _contentsGravity = gravity;
    [self gu_bridgeContents];
}

- (CGFloat)contentsScale {
    return _contentsScale;
}

- (void)setContentsScale:(CGFloat)scale {
    _contentsScale = scale;
    [self gu_bridgeContents];
}

- (CGRect)contentsCenter {
    return _contentsCenter;
}

- (void)setContentsCenter:(CGRect)center {
    _contentsCenter = center;
    IOSGuestLayerSetContentsGeometry(self, _contentsRect.origin.x,
                                     _contentsRect.origin.y,
                                     _contentsRect.size.width,
                                     _contentsRect.size.height, center.origin.x,
                                     center.origin.y, center.size.width,
                                     center.size.height);
}

// --- Rendering properties ----------------------------------------

- (void)gu_bridgeProps {
    NSInteger flags = 0;
    if (_needsDisplayOnBoundsChange) {
        flags |= 1;
    }
    if (_drawsAsynchronously) {
        flags |= 2;
    }
    if (_shouldRasterize) {
        flags |= 4;
    }
    if (_allowsGroupOpacity) {
        flags |= 8;
    }
    if (_allowsEdgeAntialiasing) {
        flags |= 16;
    }
    IOSGuestLayerSetProps(self, flags, (NSInteger)_edgeAntialiasingMask,
                          _rasterizationScale, _minificationFilterBias,
                          gq_filter_enum(_minificationFilter),
                          gq_filter_enum(_magnificationFilter));
}

- (CALayerContentsFilter)minificationFilter {
    return _minificationFilter;
}

- (void)setMinificationFilter:(CALayerContentsFilter)filter {
    _minificationFilter = filter;
    [self gu_bridgeProps];
}

- (CALayerContentsFilter)magnificationFilter {
    return _magnificationFilter;
}

- (void)setMagnificationFilter:(CALayerContentsFilter)filter {
    _magnificationFilter = filter;
    [self gu_bridgeProps];
}

- (float)minificationFilterBias {
    return _minificationFilterBias;
}

- (void)setMinificationFilterBias:(float)bias {
    _minificationFilterBias = bias;
    [self gu_bridgeProps];
}

- (BOOL)isOpaque {
    return _opaque;
}

- (void)setOpaque:(BOOL)opaque {
    _opaque = opaque;
}

- (BOOL)needsDisplayOnBoundsChange {
    return _needsDisplayOnBoundsChange;
}

- (void)setNeedsDisplayOnBoundsChange:(BOOL)flag {
    _needsDisplayOnBoundsChange = flag;
    [self gu_bridgeProps];
}

- (BOOL)drawsAsynchronously {
    return _drawsAsynchronously;
}

- (void)setDrawsAsynchronously:(BOOL)flag {
    _drawsAsynchronously = flag;
    [self gu_bridgeProps];
}

- (CAEdgeAntialiasingMask)edgeAntialiasingMask {
    return _edgeAntialiasingMask;
}

- (void)setEdgeAntialiasingMask:(CAEdgeAntialiasingMask)mask {
    _edgeAntialiasingMask = mask;
    [self gu_bridgeProps];
}

- (BOOL)allowsEdgeAntialiasing {
    return _allowsEdgeAntialiasing;
}

- (void)setAllowsEdgeAntialiasing:(BOOL)flag {
    _allowsEdgeAntialiasing = flag;
    [self gu_bridgeProps];
}

- (BOOL)allowsGroupOpacity {
    return _allowsGroupOpacity;
}

- (void)setAllowsGroupOpacity:(BOOL)flag {
    _allowsGroupOpacity = flag;
    [self gu_bridgeProps];
}

- (BOOL)shouldRasterize {
    return _shouldRasterize;
}

- (void)setShouldRasterize:(BOOL)flag {
    _shouldRasterize = flag;
    [self gu_bridgeProps];
}

- (CGFloat)rasterizationScale {
    return _rasterizationScale;
}

- (void)setRasterizationScale:(CGFloat)scale {
    _rasterizationScale = scale;
    [self gu_bridgeProps];
}

// --- Filters -------------------------------------------------------

- (void)gu_bridgeFilters {
    const char *filterPtrs[32];
    const char *backgroundPtrs[32];
    NSUInteger filterCount = [_filters count];
    if (filterCount > 32) {
        filterCount = 32;
    }
    for (NSUInteger i = 0; i < filterCount; i++) {
        id filter = [_filters objectAtIndex:i];
        filterPtrs[i] = [filter respondsToSelector:@selector(UTF8String)]
                            ? [filter UTF8String]
                            : "";
    }
    NSUInteger backgroundCount = [_backgroundFilters count];
    if (backgroundCount > 32) {
        backgroundCount = 32;
    }
    for (NSUInteger i = 0; i < backgroundCount; i++) {
        id filter = [_backgroundFilters objectAtIndex:i];
        backgroundPtrs[i] = [filter respondsToSelector:@selector(UTF8String)]
                                ? [filter UTF8String]
                                : "";
    }
    const char *compositing = nil;
    if (_compositingFilter &&
        [_compositingFilter respondsToSelector:@selector(UTF8String)]) {
        compositing = [_compositingFilter UTF8String];
    }
    IOSGuestLayerSetFilters(self, compositing, filterPtrs, (NSInteger)filterCount,
                            backgroundPtrs, (NSInteger)backgroundCount);
}

- (id)compositingFilter {
    return _compositingFilter;
}

- (void)setCompositingFilter:(id)filter {
    _compositingFilter = filter;
    [self gu_bridgeFilters];
}

- (NSArray *)filters {
    return _filters;
}

- (void)setFilters:(NSArray *)filters {
    _filters = filters;
    [self gu_bridgeFilters];
}

- (NSArray *)backgroundFilters {
    return _backgroundFilters;
}

- (void)setBackgroundFilters:(NSArray *)filters {
    _backgroundFilters = filters;
    [self gu_bridgeFilters];
}

// --- Identity, delegate, actions -----------------------------------

- (NSString *)name {
    return _name;
}

- (void)setName:(NSString *)name {
    _name = name;
    IOSGuestLayerSetName(self, [name UTF8String]);
}

- (id)delegate {
    return _delegate;
}

- (void)setDelegate:(id)delegate {
    _delegate = delegate;
}

- (NSDictionary *)style {
    return _style;
}

- (void)setStyle:(NSDictionary *)style {
    _style = style;
}

- (NSDictionary *)actions {
    return _actions;
}

- (void)setActions:(NSDictionary *)actions {
    _actions = actions ? [NSMutableDictionary dictionaryWithDictionary:actions]
                       : nil;
}

- (id<CAAction>)actionForKey:(NSString *)event {
    if (_delegate &&
        [_delegate respondsToSelector:@selector(actionForLayer:forKey:)]) {
        id action = [_delegate actionForLayer:self forKey:event];
        if (action) {
            return action;
        }
    }
    id action = [_actions objectForKey:event];
    if (action) {
        return action;
    }
    return [[self class] defaultActionForKey:event];
}

+ (id<CAAction>)defaultActionForKey:(NSString *)event {
    // Implicit animations are not modeled: property
    // changes apply immediately, so no default action.
    return nil;
}

// --- Display -------------------------------------------------------

- (void)setNeedsDisplay {
    _needsDisplay = YES;
    if (gq_transactionDepth > 0) {
        NSMutableArray *pending = gq_pendingDisplay();
        if (![pending containsObject:self]) {
            [pending addObject:self];
        }
        return;
    }
    [self displayIfNeeded];
}

- (void)setNeedsDisplayInRect:(CGRect)rect {
    [self setNeedsDisplay];
}

- (BOOL)needsDisplay {
    return _needsDisplay;
}

- (void)displayIfNeeded {
    if (_needsDisplay) {
        [self display];
    }
}

- (void)display {
    _needsDisplay = NO;
    if (_delegate &&
        [_delegate respondsToSelector:@selector(displayLayer:)]) {
        [_delegate displayLayer:self];
        return;
    }
    if (_delegate &&
        [_delegate respondsToSelector:@selector(layerWillDraw:)]) {
        [_delegate layerWillDraw:self];
    }
    BOOL delegateDraws = _delegate &&
        [_delegate respondsToSelector:@selector(drawLayer:inContext:)];
    BOOL subclassDraws = _kind == 0 && [self class] != [CALayer class];
    if (!delegateDraws && !subclassDraws) {
        return;
    }
    CGRect bounds = [self bounds];
    if (bounds.size.width <= 0 || bounds.size.height <= 0) {
        return;
    }
    CGFloat scale = _contentsScale > 0 ? _contentsScale : 1;
    if (!IOSGuestLayerBeginImage(bounds.size.width, bounds.size.height, scale)) {
        return;
    }
    CGContextRef context = UIGraphicsGetCurrentContext();
    if (delegateDraws) {
        [_delegate drawLayer:self inContext:context];
    } else {
        [self drawInContext:context];
    }
    unsigned long token = IOSGuestLayerEndImage(scale);
    if (token == 0) {
        return;
    }
    UIImage *image = [[UIImage alloc] init];
    image->_kind = 3;
    image->_hostToken = token;
    image->_width = bounds.size.width;
    image->_height = bounds.size.height;
    image->_scale = scale;
    [self setContents:image];
}

- (void)drawInContext:(CGContextRef)context {
}

- (void)renderInContext:(CGContextRef)context {
    // Renders this layer's own paint into the context.
    // Sublayer rendering and masks are not reproduced
    // here; the host frame path draws the full tree.
    [self displayIfNeeded];
    if (_delegate &&
        [_delegate respondsToSelector:@selector(drawLayer:inContext:)]) {
        [_delegate drawLayer:self inContext:context];
    } else if (_kind == 0 && [self class] != [CALayer class]) {
        [self drawInContext:context];
    }
}

// --- Layout --------------------------------------------------------

- (void)setNeedsLayout {
    _needsLayout = YES;
}

- (BOOL)needsLayout {
    return _needsLayout;
}

- (void)layoutIfNeeded {
    if (!_needsLayout) {
        return;
    }
    _needsLayout = NO;
    [self layoutSublayers];
    for (NSUInteger i = 0; i < [_sublayers count]; i++) {
        [[_sublayers objectAtIndex:i] layoutIfNeeded];
    }
}

- (void)layoutSublayers {
    if (_delegate &&
        [_delegate respondsToSelector:@selector(layoutSublayersOfLayer:)]) {
        [_delegate layoutSublayersOfLayer:self];
    }
}

- (CGSize)preferredFrameSize {
    return [self bounds].size;
}

- (void)resizeWithOldSuperlayerSize:(CGSize)size {
}

- (void)resizeSublayersWithOldSize:(CGSize)size {
}

// --- Presentation / model ------------------------------------------

- (CALayer *)presentationLayer {
    // Animations apply their final value immediately, so
    // the presentation values equal the model values.
    return [[[self class] alloc] initWithLayer:self];
}

- (CALayer *)modelLayer {
    return _modelLayer ? _modelLayer : self;
}

- (id)copyWithZone:(void *)zone {
    return [[[self class] alloc] initWithLayer:self];
}

// --- Animations ----------------------------------------------------
//
// Animations apply their final value immediately with
// timing recorded on the animation object. The delegate
// receives animationDidStart: then
// animationDidStop:finished: (finished YES)
// synchronously from addAnimation:forKey:.

- (void)addAnimation:(CAAnimation *)animation forKey:(NSString *)key {
    if (!animation) {
        return;
    }
    CAAnimation *copy = [animation copyWithZone:nil];
    NSString *storeKey = key ? key : @"";
    if (![_animations objectForKey:storeKey]) {
        [_animationOrder addObject:storeKey];
    }
    [_animations setObject:copy forKey:storeKey];
    id delegate = [copy delegate];
    if (delegate &&
        [delegate respondsToSelector:@selector(animationDidStart:)]) {
        [delegate animationDidStart:copy];
    }
    [self gu_applyAnimation:copy];
    if (delegate &&
        [delegate respondsToSelector:@selector(animationDidStop:finished:)]) {
        [delegate animationDidStop:copy finished:YES];
    }
    if ([copy isRemovedOnCompletion]) {
        [self removeAnimationForKey:storeKey];
    }
}

- (void)removeAnimationForKey:(NSString *)key {
    if (!key) {
        return;
    }
    [_animations removeObjectForKey:key];
    [_animationOrder removeObject:key];
}

- (void)removeAllAnimations {
    [_animations removeAllObjects];
    [_animationOrder removeAllObjects];
}

- (CAAnimation *)animationForKey:(NSString *)key {
    return key ? [_animations objectForKey:key] : nil;
}

- (NSArray *)animationKeys {
    return [NSArray arrayWithArray:_animationOrder];
}

static void gq_path_last_point(void *info, const CGPathElement *element) {
    CGPoint *last = (CGPoint *)info;
    switch (element->type) {
        case kCGPathElementMoveToPoint:
        case kCGPathElementAddLineToPoint:
            *last = element->points[0];
            break;
        case kCGPathElementAddQuadCurveToPoint:
            *last = element->points[1];
            break;
        case kCGPathElementAddCurveToPoint:
            *last = element->points[2];
            break;
        default:
            break;
    }
}

- (void)gu_applyAnimation:(CAAnimation *)animation {
    if ([animation isKindOfClass:[CAAnimationGroup class]]) {
        NSArray *children = [(CAAnimationGroup *)animation animations];
        for (NSUInteger i = 0; i < [children count]; i++) {
            [self gu_applyAnimation:[children objectAtIndex:i]];
        }
        return;
    }
    if ([animation isKindOfClass:[CATransition class]]) {
        return;
    }
    if (![animation isKindOfClass:[CAPropertyAnimation class]]) {
        return;
    }
    CAPropertyAnimation *property = (CAPropertyAnimation *)animation;
    NSString *keyPath = [property keyPath];
    if (!keyPath) {
        return;
    }
    id finalValue = nil;
    if ([animation isKindOfClass:[CAKeyframeAnimation class]]) {
        CAKeyframeAnimation *keyframe = (CAKeyframeAnimation *)animation;
        NSArray *values = [keyframe values];
        if ([values count] > 0) {
            finalValue = [values objectAtIndex:[values count] - 1];
        } else if ([keyframe path]) {
            CGPoint last = [self position];
            CGPathApply([keyframe path], &last, gq_path_last_point);
            finalValue = [NSValue valueWithCGPoint:last];
        }
    } else if ([animation isKindOfClass:[CABasicAnimation class]]) {
        CABasicAnimation *basic = (CABasicAnimation *)animation;
        if ([basic toValue]) {
            finalValue = [basic toValue];
        } else if ([basic byValue]) {
            id current = [self gu_valueForKeyPath:keyPath];
            if ([current isKindOfClass:[NSNumber class]] &&
                [[basic byValue] isKindOfClass:[NSNumber class]]) {
                finalValue = [NSNumber
                    numberWithDouble:[current doubleValue] +
                                     [[basic byValue] doubleValue]];
            }
        } else if ([basic fromValue]) {
            finalValue = [basic fromValue];
        }
    }
    if (finalValue) {
        [self gu_applyValue:finalValue forKeyPath:keyPath];
    }
}

- (void)gu_applyValue:(id)value forKeyPath:(NSString *)keyPath {
    if ([keyPath isEqualToString:@"opacity"]) {
        [self setOpacity:[value floatValue]];
    } else if ([keyPath isEqualToString:@"cornerRadius"]) {
        [self setCornerRadius:[value doubleValue]];
    } else if ([keyPath isEqualToString:@"borderWidth"]) {
        [self setBorderWidth:[value doubleValue]];
    } else if ([keyPath isEqualToString:@"shadowOpacity"]) {
        [self setShadowOpacity:[value floatValue]];
    } else if ([keyPath isEqualToString:@"shadowRadius"]) {
        [self setShadowRadius:[value doubleValue]];
    } else if ([keyPath isEqualToString:@"zPosition"]) {
        [self setZPosition:[value doubleValue]];
    } else if ([keyPath isEqualToString:@"contentsScale"]) {
        [self setContentsScale:[value doubleValue]];
    } else if ([keyPath isEqualToString:@"rasterizationScale"]) {
        [self setRasterizationScale:[value doubleValue]];
    } else if ([keyPath isEqualToString:@"anchorPointZ"]) {
        [self setAnchorPointZ:[value doubleValue]];
    } else if ([keyPath isEqualToString:@"backgroundColor"]) {
        [self setBackgroundColor:(CGColorRef)value];
    } else if ([keyPath isEqualToString:@"borderColor"]) {
        [self setBorderColor:(CGColorRef)value];
    } else if ([keyPath isEqualToString:@"shadowColor"]) {
        [self setShadowColor:(CGColorRef)value];
    } else if ([keyPath isEqualToString:@"bounds"]) {
        [self setBounds:[value CGRectValue]];
    } else if ([keyPath isEqualToString:@"frame"]) {
        [self setFrame:[value CGRectValue]];
    } else if ([keyPath isEqualToString:@"position"]) {
        [self setPosition:[value CGPointValue]];
    } else if ([keyPath isEqualToString:@"anchorPoint"]) {
        [self setAnchorPoint:[value CGPointValue]];
    } else if ([keyPath isEqualToString:@"shadowOffset"]) {
        [self setShadowOffset:[value CGSizeValue]];
    } else if ([keyPath isEqualToString:@"contentsRect"]) {
        [self setContentsRect:[value CGRectValue]];
    } else if ([keyPath isEqualToString:@"contentsCenter"]) {
        [self setContentsCenter:[value CGRectValue]];
    } else if ([keyPath isEqualToString:@"transform"]) {
        [self setTransform:[value CATransform3DValue]];
    } else if ([keyPath isEqualToString:@"sublayerTransform"]) {
        [self setSublayerTransform:[value CATransform3DValue]];
    } else if ([keyPath isEqualToString:@"contents"]) {
        [self setContents:value];
    } else if ([keyPath isEqualToString:@"hidden"]) {
        [self setHidden:[value boolValue]];
    } else if ([keyPath isEqualToString:@"masksToBounds"]) {
        [self setMasksToBounds:[value boolValue]];
    } else if ([keyPath isEqualToString:@"transform.rotation"] ||
               [keyPath isEqualToString:@"transform.rotation.z"]) {
        [self setTransform:CATransform3DRotate(_transform, [value doubleValue],
                                               0, 0, 1)];
    } else if ([keyPath isEqualToString:@"transform.rotation.x"]) {
        [self setTransform:CATransform3DRotate(_transform, [value doubleValue],
                                               1, 0, 0)];
    } else if ([keyPath isEqualToString:@"transform.rotation.y"]) {
        [self setTransform:CATransform3DRotate(_transform, [value doubleValue],
                                               0, 1, 0)];
    } else if ([keyPath isEqualToString:@"transform.scale"]) {
        double scale = [value doubleValue];
        [self setTransform:CATransform3DScale(_transform, scale, scale, 1)];
    } else if ([keyPath isEqualToString:@"transform.scale.x"]) {
        [self setTransform:CATransform3DScale(_transform, [value doubleValue], 1, 1)];
    } else if ([keyPath isEqualToString:@"transform.scale.y"]) {
        [self setTransform:CATransform3DScale(_transform, 1, [value doubleValue], 1)];
    } else if ([keyPath isEqualToString:@"transform.translation.x"]) {
        [self setTransform:CATransform3DTranslate(_transform, [value doubleValue], 0, 0)];
    } else if ([keyPath isEqualToString:@"transform.translation.y"]) {
        [self setTransform:CATransform3DTranslate(_transform, 0, [value doubleValue], 0)];
    } else if ([keyPath isEqualToString:@"colors"] &&
               [self respondsToSelector:@selector(setColors:)]) {
        [self performSelector:@selector(setColors:) withObject:value];
    } else if ([keyPath isEqualToString:@"locations"] &&
               [self respondsToSelector:@selector(setLocations:)]) {
        [self performSelector:@selector(setLocations:) withObject:value];
    } else if ([keyPath isEqualToString:@"path"] &&
               [self respondsToSelector:@selector(setPath:)]) {
        [self performSelector:@selector(setPath:) withObject:value];
    } else if ([keyPath isEqualToString:@"fillColor"] &&
               [self respondsToSelector:@selector(setFillColor:)]) {
        [self performSelector:@selector(setFillColor:) withObject:value];
    } else if ([keyPath isEqualToString:@"strokeColor"] &&
               [self respondsToSelector:@selector(setStrokeColor:)]) {
        [self performSelector:@selector(setStrokeColor:) withObject:value];
    } else if ([keyPath isEqualToString:@"lineWidth"] &&
               [self respondsToSelector:@selector(setLineWidth:)]) {
        [(CAShapeLayer *)self setLineWidth:[value doubleValue]];
    } else if ([keyPath isEqualToString:@"strokeStart"] &&
               [self respondsToSelector:@selector(setStrokeStart:)]) {
        [(CAShapeLayer *)self setStrokeStart:[value doubleValue]];
    } else if ([keyPath isEqualToString:@"strokeEnd"] &&
               [self respondsToSelector:@selector(setStrokeEnd:)]) {
        [(CAShapeLayer *)self setStrokeEnd:[value doubleValue]];
    } else if ([keyPath isEqualToString:@"string"] &&
               [self respondsToSelector:@selector(setString:)]) {
        [self performSelector:@selector(setString:) withObject:value];
    } else if ([keyPath isEqualToString:@"fontSize"] &&
               [self respondsToSelector:@selector(setFontSize:)]) {
        [(CATextLayer *)self setFontSize:[value doubleValue]];
    } else if ([keyPath isEqualToString:@"foregroundColor"] &&
               [self respondsToSelector:@selector(setForegroundColor:)]) {
        [self performSelector:@selector(setForegroundColor:) withObject:value];
    }
}

- (id)gu_valueForKeyPath:(NSString *)keyPath {
    if ([keyPath isEqualToString:@"opacity"]) {
        return [NSNumber numberWithFloat:[self opacity]];
    }
    if ([keyPath isEqualToString:@"cornerRadius"]) {
        return [NSNumber numberWithDouble:_cornerRadius];
    }
    if ([keyPath isEqualToString:@"borderWidth"]) {
        return [NSNumber numberWithDouble:_borderWidth];
    }
    if ([keyPath isEqualToString:@"shadowOpacity"]) {
        return [NSNumber numberWithFloat:_shadowOpacity];
    }
    if ([keyPath isEqualToString:@"shadowRadius"]) {
        return [NSNumber numberWithDouble:_shadowRadius];
    }
    if ([keyPath isEqualToString:@"zPosition"]) {
        return [NSNumber numberWithDouble:_zPosition];
    }
    if ([keyPath isEqualToString:@"bounds"]) {
        return [NSValue valueWithCGRect:[self bounds]];
    }
    if ([keyPath isEqualToString:@"frame"]) {
        return [NSValue valueWithCGRect:[self frame]];
    }
    if ([keyPath isEqualToString:@"position"]) {
        return [NSValue valueWithCGPoint:[self position]];
    }
    if ([keyPath isEqualToString:@"anchorPoint"]) {
        return [NSValue valueWithCGPoint:_anchorPoint];
    }
    if ([keyPath isEqualToString:@"shadowOffset"]) {
        return [NSValue valueWithCGSize:_shadowOffset];
    }
    if ([keyPath isEqualToString:@"transform"]) {
        return [NSValue valueWithCATransform3D:_transform];
    }
    if ([keyPath isEqualToString:@"backgroundColor"]) {
        return (id)[self backgroundColor];
    }
    if ([keyPath isEqualToString:@"borderColor"]) {
        return (id)_borderColor;
    }
    if ([keyPath isEqualToString:@"shadowColor"]) {
        return (id)_shadowColor;
    }
    if ([keyPath isEqualToString:@"contents"]) {
        return _contents;
    }
    if ([keyPath isEqualToString:@"hidden"]) {
        return [NSNumber numberWithBool:[self isHidden]];
    }
    if ([keyPath isEqualToString:@"masksToBounds"]) {
        return [NSNumber numberWithBool:_masksToBounds];
    }
    if ([keyPath isEqualToString:@"name"]) {
        return _name;
    }
    if ([keyPath isEqualToString:@"colors"] &&
        [self respondsToSelector:@selector(colors)]) {
        return [(CAGradientLayer *)self colors];
    }
    if ([keyPath isEqualToString:@"path"] &&
        [self respondsToSelector:@selector(path)]) {
        return (id)[(CAShapeLayer *)self path];
    }
    return nil;
}

- (id)valueForKey:(NSString *)key {
    return [self gu_valueForKeyPath:key];
}

- (void)setValue:(id)value forKey:(NSString *)key {
    [self gu_applyValue:value forKeyPath:key];
}

- (id)valueForKeyPath:(NSString *)keyPath {
    return [self gu_valueForKeyPath:keyPath];
}

- (void)setValue:(id)value forKeyPath:(NSString *)keyPath {
    [self gu_applyValue:value forKeyPath:keyPath];
}

// --- Coordinate conversion -------------------------------------------
//
// Translation-only conversion through the superlayer
// chain (frame origins minus bounds origins); layer
// transforms do not participate.

- (CGPoint)gu_convertPoint:(CGPoint)point toLayer:(CALayer *)target {
    CGPoint result = point;
    CALayer *layer = self;
    while (layer && layer != target) {
        CGRect frame = [layer frame];
        CGRect bounds = [layer bounds];
        result.x += frame.origin.x - bounds.origin.x;
        result.y += frame.origin.y - bounds.origin.y;
        layer = layer->_superlayer;
    }
    if (target) {
        NSMutableArray *chain = [[NSMutableArray alloc] init];
        CALayer *cursor = target;
        while (cursor && cursor != layer) {
            [chain addObject:cursor];
            cursor = cursor->_superlayer;
        }
        for (NSUInteger i = [chain count]; i > 0; i--) {
            CALayer *step = [chain objectAtIndex:i - 1];
            CGRect frame = [step frame];
            CGRect bounds = [step bounds];
            result.x -= frame.origin.x - bounds.origin.x;
            result.y -= frame.origin.y - bounds.origin.y;
        }
    }
    return result;
}

- (CGPoint)convertPoint:(CGPoint)point fromLayer:(CALayer *)layer {
    if (!layer) {
        return [self gu_convertPoint:point toLayer:nil];
    }
    return [layer gu_convertPoint:point toLayer:self];
}

- (CGPoint)convertPoint:(CGPoint)point toLayer:(CALayer *)layer {
    return [self gu_convertPoint:point toLayer:layer];
}

- (CGRect)convertRect:(CGRect)rect fromLayer:(CALayer *)layer {
    CGPoint origin = [self convertPoint:rect.origin fromLayer:layer];
    return CGRectMake(origin.x, origin.y, rect.size.width, rect.size.height);
}

- (CGRect)convertRect:(CGRect)rect toLayer:(CALayer *)layer {
    CGPoint origin = [self convertPoint:rect.origin toLayer:layer];
    return CGRectMake(origin.x, origin.y, rect.size.width, rect.size.height);
}

- (BOOL)containsPoint:(CGPoint)point {
    CGRect bounds = [self bounds];
    return point.x >= bounds.origin.x &&
           point.x < bounds.origin.x + bounds.size.width &&
           point.y >= bounds.origin.y &&
           point.y < bounds.origin.y + bounds.size.height;
}

- (CALayer *)hitTest:(CGPoint)point {
    if ([self isHidden]) {
        return nil;
    }
    // `point` is in the superlayer's coordinate system.
    CGRect frame = [self frame];
    CGRect bounds = [self bounds];
    CGPoint local = CGPointMake(point.x - frame.origin.x + bounds.origin.x,
                                point.y - frame.origin.y + bounds.origin.y);
    if (![self containsPoint:local]) {
        return nil;
    }
    for (NSUInteger i = [_sublayers count]; i > 0; i--) {
        CALayer *child = [_sublayers objectAtIndex:i - 1];
        CALayer *hit = [child hitTest:local];
        if (hit) {
            return hit;
        }
    }
    return self;
}

@end

// --- View binding ----------------------------------------------------

@implementation CALayer (GUViewBinding)

- (void)gu_bindToView:(UIView *)view {
    _view = view;
    IOSGuestLayerBindView(self, view, _kind);
    _masksToBounds = view->_clipsToBounds;
    _transform = CATransform3DMakeAffineTransform([view transform]);
    _contentsScale = [[UIScreen mainScreen] scale];
    [self gu_bridgeCorner];
    [self gu_bridgeBorder];
    [self gu_bridgeShadow];
    [self gu_bridgeProps];
    [self gu_bridgeTransform];
    IOSGuestLayerSetBounds(self, [view bounds].origin.x, [view bounds].origin.y,
                           [view bounds].size.width, [view bounds].size.height);
    CGPoint position = [self position];
    IOSGuestLayerSetPositionAnchor(self, position.x, position.y,
                                   _anchorPoint.x, _anchorPoint.y);
}

- (void)gu_syncAffineTransform:(CGAffineTransform)transform {
    if (_syncingTransform) {
        return;
    }
    _transform = CATransform3DMakeAffineTransform(transform);
    [self gu_bridgeTransform];
}

- (void)gu_setMasksToBoundsFromView:(BOOL)masks {
    _masksToBounds = masks;
    [self gu_bridgeCorner];
}

- (void)gu_viewSizeChanged {
    if (_needsDisplayOnBoundsChange) {
        [self setNeedsDisplay];
    }
}

@end

// --- CAGradientLayer -------------------------------------------

@implementation CAGradientLayer

- (NSInteger)gu_kind {
    return 1;
}

- (id)init {
    self = [super init];
    if (!self) {
        return nil;
    }
    _colors = nil;
    _locations = nil;
    _startPoint = CGPointMake(0.5, 0);
    _endPoint = CGPointMake(0.5, 1);
    _type = kCAGradientLayerAxial;
    [self gu_bridgeGradient];
    return self;
}

- (void)gu_bridgeGradient {
    double colors[64 * 4];
    double locations[64];
    NSUInteger count = [_colors count];
    if (count > 64) {
        count = 64;
    }
    for (NSUInteger i = 0; i < count; i++) {
        double r, g, b, a;
        NSInteger has;
        gq_color_parts((CGColorRef)[_colors objectAtIndex:i], &r, &g, &b, &a,
                       &has);
        colors[i * 4] = r;
        colors[i * 4 + 1] = g;
        colors[i * 4 + 2] = b;
        colors[i * 4 + 3] = a;
    }
    const double *locationPtr = nil;
    if ([_locations count] == count && count > 0) {
        for (NSUInteger i = 0; i < count; i++) {
            locations[i] = [[_locations objectAtIndex:i] doubleValue];
        }
        locationPtr = locations;
    }
    NSInteger type = 0;
    if ([_type isEqualToString:kCAGradientLayerRadial]) {
        type = 1;
    } else if ([_type isEqualToString:kCAGradientLayerConic]) {
        type = 2;
    }
    IOSGuestLayerSetGradient(self, colors, (NSInteger)count, locationPtr, type,
                             _startPoint.x, _startPoint.y, _endPoint.x,
                             _endPoint.y);
}

- (NSArray *)colors {
    return _colors;
}

- (void)setColors:(NSArray *)colors {
    _colors = colors;
    [self gu_bridgeGradient];
}

- (NSArray *)locations {
    return _locations;
}

- (void)setLocations:(NSArray *)locations {
    _locations = locations;
    [self gu_bridgeGradient];
}

- (CGPoint)startPoint {
    return _startPoint;
}

- (void)setStartPoint:(CGPoint)point {
    _startPoint = point;
    [self gu_bridgeGradient];
}

- (CGPoint)endPoint {
    return _endPoint;
}

- (void)setEndPoint:(CGPoint)point {
    _endPoint = point;
    [self gu_bridgeGradient];
}

- (CAGradientLayerType)type {
    return _type;
}

- (void)setType:(CAGradientLayerType)type {
    _type = type;
    [self gu_bridgeGradient];
}

@end

// --- CAShapeLayer ------------------------------------------------

@implementation CAShapeLayer

- (NSInteger)gu_kind {
    return 2;
}

- (id)init {
    self = [super init];
    if (!self) {
        return nil;
    }
    _path = nil;
    _fillColor = [[UIColor blackColor] CGColor];
    _fillRule = kCAFillRuleNonZero;
    _strokeColor = nil;
    _strokeStart = 0;
    _strokeEnd = 1;
    _lineWidth = 1;
    _miterLimit = 10;
    _lineCap = kCALineCapButt;
    _lineJoin = kCALineJoinMiter;
    _lineDashPhase = 0;
    _lineDashPattern = nil;
    [self gu_bridgeShape];
    [self gu_bridgeShapeProps];
    return self;
}

- (void)gu_bridgeShape {
    double fr, fg, fb, fa, sr, sg, sb, sa;
    NSInteger hasFill, hasStroke;
    gq_color_parts(_fillColor, &fr, &fg, &fb, &fa, &hasFill);
    gq_color_parts(_strokeColor, &sr, &sg, &sb, &sa, &hasStroke);
    IOSGuestLayerSetShape(self, (unsigned long)_path, hasFill, hasStroke, fr,
                          fg, fb, fa, sr, sg, sb, sa);
}

- (void)gu_bridgeShapeProps {
    double dash[64];
    NSUInteger dashCount = [_lineDashPattern count];
    if (dashCount > 64) {
        dashCount = 64;
    }
    for (NSUInteger i = 0; i < dashCount; i++) {
        dash[i] = [[_lineDashPattern objectAtIndex:i] doubleValue];
    }
    NSInteger fillRule = [_fillRule isEqualToString:kCAFillRuleEvenOdd] ? 1 : 0;
    NSInteger lineCap = 0;
    if ([_lineCap isEqualToString:kCALineCapRound]) {
        lineCap = 1;
    } else if ([_lineCap isEqualToString:kCALineCapSquare]) {
        lineCap = 2;
    }
    NSInteger lineJoin = 0;
    if ([_lineJoin isEqualToString:kCALineJoinRound]) {
        lineJoin = 1;
    } else if ([_lineJoin isEqualToString:kCALineJoinBevel]) {
        lineJoin = 2;
    }
    IOSGuestLayerSetShapeProps(self, _lineWidth, fillRule, lineCap, lineJoin,
                               _miterLimit, _lineDashPhase, _strokeStart,
                               _strokeEnd, dash, (NSInteger)dashCount);
}

- (CGPathRef)path {
    return _path;
}

- (void)setPath:(CGPathRef)path {
    _path = CGPathRetain(path);
    [self gu_bridgeShape];
}

- (CGColorRef)fillColor {
    return _fillColor;
}

- (void)setFillColor:(CGColorRef)color {
    _fillColor = color;
    [self gu_bridgeShape];
}

- (CAFillRule)fillRule {
    return _fillRule;
}

- (void)setFillRule:(CAFillRule)rule {
    _fillRule = rule;
    [self gu_bridgeShapeProps];
}

- (CGColorRef)strokeColor {
    return _strokeColor;
}

- (void)setStrokeColor:(CGColorRef)color {
    _strokeColor = color;
    [self gu_bridgeShape];
}

- (CGFloat)strokeStart {
    return _strokeStart;
}

- (void)setStrokeStart:(CGFloat)start {
    _strokeStart = gq_clamp01(start);
    [self gu_bridgeShapeProps];
}

- (CGFloat)strokeEnd {
    return _strokeEnd;
}

- (void)setStrokeEnd:(CGFloat)end {
    _strokeEnd = gq_clamp01(end);
    [self gu_bridgeShapeProps];
}

- (CGFloat)lineWidth {
    return _lineWidth;
}

- (void)setLineWidth:(CGFloat)width {
    _lineWidth = width < 0 ? 0 : width;
    [self gu_bridgeShapeProps];
}

- (CGFloat)miterLimit {
    return _miterLimit;
}

- (void)setMiterLimit:(CGFloat)limit {
    _miterLimit = limit;
    [self gu_bridgeShapeProps];
}

- (CALineCap)lineCap {
    return _lineCap;
}

- (void)setLineCap:(CALineCap)cap {
    _lineCap = cap;
    [self gu_bridgeShapeProps];
}

- (CALineJoin)lineJoin {
    return _lineJoin;
}

- (void)setLineJoin:(CALineJoin)join {
    _lineJoin = join;
    [self gu_bridgeShapeProps];
}

- (CGFloat)lineDashPhase {
    return _lineDashPhase;
}

- (void)setLineDashPhase:(CGFloat)phase {
    _lineDashPhase = phase;
    [self gu_bridgeShapeProps];
}

- (NSArray *)lineDashPattern {
    return _lineDashPattern;
}

- (void)setLineDashPattern:(NSArray *)pattern {
    _lineDashPattern = pattern;
    [self gu_bridgeShapeProps];
}

@end

// --- CATextLayer -------------------------------------------------

@implementation CATextLayer

- (NSInteger)gu_kind {
    return 3;
}

- (id)init {
    self = [super init];
    if (!self) {
        return nil;
    }
    _string = nil;
    _font = nil;
    _fontSize = 36;
    _foregroundColor = [[UIColor blackColor] CGColor];
    _wrapped = NO;
    _truncationMode = kCATruncationNone;
    _alignmentMode = kCAAlignmentNatural;
    _allowsFontSubpixelQuantization = NO;
    [self gu_bridgeText];
    return self;
}

- (void)gu_bridgeText {
    NSString *string = nil;
    if ([_string isKindOfClass:[NSString class]]) {
        string = _string;
    } else if (_string &&
               [_string respondsToSelector:@selector(string)]) {
        string = [_string string];
    }
    NSString *fontName = nil;
    if ([_font isKindOfClass:[UIFont class]]) {
        fontName = [(UIFont *)_font fontName];
    } else if ([_font isKindOfClass:[NSString class]]) {
        fontName = _font;
    }
    NSInteger alignment = 0;
    if ([_alignmentMode isEqualToString:kCAAlignmentLeft]) {
        alignment = 1;
    } else if ([_alignmentMode isEqualToString:kCAAlignmentCenter]) {
        alignment = 2;
    } else if ([_alignmentMode isEqualToString:kCAAlignmentRight]) {
        alignment = 3;
    } else if ([_alignmentMode isEqualToString:kCAAlignmentJustified]) {
        alignment = 4;
    }
    double r, g, b, a;
    NSInteger has;
    gq_color_parts(_foregroundColor, &r, &g, &b, &a, &has);
    if (!has) {
        r = 0;
        g = 0;
        b = 0;
        a = 1;
    }
    IOSGuestLayerSetText(self, [string UTF8String], [fontName UTF8String],
                         alignment, _wrapped ? 1 : 0, _fontSize, r, g, b, a);
}

- (id)string {
    return _string;
}

- (void)setString:(id)string {
    _string = string;
    [self gu_bridgeText];
}

- (id)font {
    return _font;
}

- (void)setFont:(id)font {
    _font = font;
    [self gu_bridgeText];
}

- (CGFloat)fontSize {
    return _fontSize;
}

- (void)setFontSize:(CGFloat)size {
    _fontSize = size;
    [self gu_bridgeText];
}

- (CGColorRef)foregroundColor {
    return _foregroundColor;
}

- (void)setForegroundColor:(CGColorRef)color {
    _foregroundColor = color;
    [self gu_bridgeText];
}

- (BOOL)isWrapped {
    return _wrapped;
}

- (void)setWrapped:(BOOL)wrapped {
    _wrapped = wrapped;
    [self gu_bridgeText];
}

- (CATruncationMode)truncationMode {
    return _truncationMode;
}

- (void)setTruncationMode:(CATruncationMode)mode {
    _truncationMode = mode;
}

- (CAAlignmentMode)alignmentMode {
    return _alignmentMode;
}

- (void)setAlignmentMode:(CAAlignmentMode)mode {
    _alignmentMode = mode;
    [self gu_bridgeText];
}

- (BOOL)allowsFontSubpixelQuantization {
    return _allowsFontSubpixelQuantization;
}

- (void)setAllowsFontSubpixelQuantization:(BOOL)flag {
    _allowsFontSubpixelQuantization = flag;
}

@end

// --- CATransformLayer ----------------------------------------------

@implementation CATransformLayer

- (NSInteger)gu_kind {
    return 4;
}

@end

// --- CAScrollLayer ---------------------------------------------------

@implementation CAScrollLayer

- (NSInteger)gu_kind {
    return 5;
}

- (id)init {
    self = [super init];
    if (!self) {
        return nil;
    }
    _scrollMode = kCAScrollBoth;
    return self;
}

- (CAScrollMode)scrollMode {
    return _scrollMode;
}

- (void)setScrollMode:(CAScrollMode)mode {
    _scrollMode = mode;
}

- (void)scrollToPoint:(CGPoint)point {
    CGRect bounds = [self bounds];
    bounds.origin = point;
    [self setBounds:bounds];
}

- (void)scrollToRect:(CGRect)rect {
    [self scrollToPoint:rect.origin];
}

@end

// --- CATiledLayer ------------------------------------------------------

@implementation CATiledLayer

- (NSInteger)gu_kind {
    return 6;
}

- (id)init {
    self = [super init];
    if (!self) {
        return nil;
    }
    _tileSize = CGSizeMake(256, 256);
    _levelsOfDetail = 1;
    _levelsOfDetailBias = 0;
    return self;
}

+ (CFTimeInterval)fadeDuration {
    return 0.25;
}

- (CGSize)tileSize {
    return _tileSize;
}

- (void)setTileSize:(CGSize)size {
    _tileSize = size;
}

- (NSUInteger)levelsOfDetail {
    return _levelsOfDetail;
}

- (void)setLevelsOfDetail:(NSUInteger)levels {
    _levelsOfDetail = levels;
}

- (CGFloat)levelsOfDetailBias {
    return _levelsOfDetailBias;
}

- (void)setLevelsOfDetailBias:(CGFloat)bias {
    _levelsOfDetailBias = bias;
}

@end

// --- CAReplicatorLayer ---------------------------------------------------

@implementation CAReplicatorLayer

- (NSInteger)gu_kind {
    return 7;
}

- (id)init {
    self = [super init];
    if (!self) {
        return nil;
    }
    _instanceCount = 1;
    _preservesDepth = NO;
    _instanceDelay = 0;
    _instanceTransform = CATransform3DIdentity;
    _instanceColor = [[UIColor whiteColor] CGColor];
    _instanceRedOffset = 0;
    _instanceGreenOffset = 0;
    _instanceBlueOffset = 0;
    _instanceAlphaOffset = 0;
    return self;
}

- (NSInteger)instanceCount {
    return _instanceCount;
}

- (void)setInstanceCount:(NSInteger)count {
    // Stored; host rendering draws one instance.
    _instanceCount = count;
}

- (BOOL)preservesDepth {
    return _preservesDepth;
}

- (void)setPreservesDepth:(BOOL)flag {
    _preservesDepth = flag;
}

- (CFTimeInterval)instanceDelay {
    return _instanceDelay;
}

- (void)setInstanceDelay:(CFTimeInterval)delay {
    _instanceDelay = delay;
}

- (CATransform3D)instanceTransform {
    return _instanceTransform;
}

- (void)setInstanceTransform:(CATransform3D)transform {
    _instanceTransform = transform;
}

- (CGColorRef)instanceColor {
    return _instanceColor;
}

- (void)setInstanceColor:(CGColorRef)color {
    _instanceColor = color;
}

- (float)instanceRedOffset {
    return _instanceRedOffset;
}

- (void)setInstanceRedOffset:(float)offset {
    _instanceRedOffset = offset;
}

- (float)instanceGreenOffset {
    return _instanceGreenOffset;
}

- (void)setInstanceGreenOffset:(float)offset {
    _instanceGreenOffset = offset;
}

- (float)instanceBlueOffset {
    return _instanceBlueOffset;
}

- (void)setInstanceBlueOffset:(float)offset {
    _instanceBlueOffset = offset;
}

- (float)instanceAlphaOffset {
    return _instanceAlphaOffset;
}

- (void)setInstanceAlphaOffset:(float)offset {
    _instanceAlphaOffset = offset;
}

@end

// --- CAEmitterCell ---------------------------------------------------
//
// Particle properties are stored; host rendering does
// not simulate particles.

@implementation CAEmitterCell

+ (CAEmitterCell *)emitterCell {
    return [[CAEmitterCell alloc] init];
}

- (id)init {
    self = [super init];
    if (!self) {
        return nil;
    }
    _enabled = YES;
    _birthRate = 0;
    _lifetime = 0;
    _scale = 1;
    _contentsRect = CGRectMake(0, 0, 1, 1);
    _contentsScale = 1;
    return self;
}

- (NSString *)name { return _name; }
- (void)setName:(NSString *)name { _name = name; }
- (BOOL)isEnabled { return _enabled; }
- (void)setEnabled:(BOOL)enabled { _enabled = enabled; }
- (float)birthRate { return _birthRate; }
- (void)setBirthRate:(float)rate { _birthRate = rate; }
- (float)lifetime { return _lifetime; }
- (void)setLifetime:(float)lifetime { _lifetime = lifetime; }
- (float)lifetimeRange { return _lifetimeRange; }
- (void)setLifetimeRange:(float)range { _lifetimeRange = range; }
- (CGFloat)emissionLatitude { return _emissionLatitude; }
- (void)setEmissionLatitude:(CGFloat)value { _emissionLatitude = value; }
- (CGFloat)emissionLongitude { return _emissionLongitude; }
- (void)setEmissionLongitude:(CGFloat)value { _emissionLongitude = value; }
- (CGFloat)emissionRange { return _emissionRange; }
- (void)setEmissionRange:(CGFloat)value { _emissionRange = value; }
- (CGFloat)velocity { return _velocity; }
- (void)setVelocity:(CGFloat)value { _velocity = value; }
- (CGFloat)velocityRange { return _velocityRange; }
- (void)setVelocityRange:(CGFloat)value { _velocityRange = value; }
- (CGFloat)xAcceleration { return _xAcceleration; }
- (void)setXAcceleration:(CGFloat)value { _xAcceleration = value; }
- (CGFloat)yAcceleration { return _yAcceleration; }
- (void)setYAcceleration:(CGFloat)value { _yAcceleration = value; }
- (CGFloat)zAcceleration { return _zAcceleration; }
- (void)setZAcceleration:(CGFloat)value { _zAcceleration = value; }
- (CGFloat)scale { return _scale; }
- (void)setScale:(CGFloat)value { _scale = value; }
- (CGFloat)scaleRange { return _scaleRange; }
- (void)setScaleRange:(CGFloat)value { _scaleRange = value; }
- (CGFloat)scaleSpeed { return _scaleSpeed; }
- (void)setScaleSpeed:(CGFloat)value { _scaleSpeed = value; }
- (CGFloat)spin { return _spin; }
- (void)setSpin:(CGFloat)value { _spin = value; }
- (CGFloat)spinRange { return _spinRange; }
- (void)setSpinRange:(CGFloat)value { _spinRange = value; }
- (CGColorRef)color { return _color; }
- (void)setColor:(CGColorRef)color { _color = color; }
- (float)redRange { return _redRange; }
- (void)setRedRange:(float)value { _redRange = value; }
- (float)greenRange { return _greenRange; }
- (void)setGreenRange:(float)value { _greenRange = value; }
- (float)blueRange { return _blueRange; }
- (void)setBlueRange:(float)value { _blueRange = value; }
- (float)alphaRange { return _alphaRange; }
- (void)setAlphaRange:(float)value { _alphaRange = value; }
- (float)redSpeed { return _redSpeed; }
- (void)setRedSpeed:(float)value { _redSpeed = value; }
- (float)greenSpeed { return _greenSpeed; }
- (void)setGreenSpeed:(float)value { _greenSpeed = value; }
- (float)blueSpeed { return _blueSpeed; }
- (void)setBlueSpeed:(float)value { _blueSpeed = value; }
- (float)alphaSpeed { return _alphaSpeed; }
- (void)setAlphaSpeed:(float)value { _alphaSpeed = value; }
- (id)contents { return _contents; }
- (void)setContents:(id)contents { _contents = contents; }
- (CGRect)contentsRect { return _contentsRect; }
- (void)setContentsRect:(CGRect)rect { _contentsRect = rect; }
- (CGFloat)contentsScale { return _contentsScale; }
- (void)setContentsScale:(CGFloat)scale { _contentsScale = scale; }
- (NSArray *)emitterCells { return _emitterCells; }
- (void)setEmitterCells:(NSArray *)cells { _emitterCells = cells; }
- (NSDictionary *)style { return _style; }
- (void)setStyle:(NSDictionary *)style { _style = style; }

@end

// --- CAEmitterLayer ----------------------------------------------------

@implementation CAEmitterLayer

- (NSInteger)gu_kind {
    return 8;
}

- (id)init {
    self = [super init];
    if (!self) {
        return nil;
    }
    _birthRate = 1;
    _lifetime = 1;
    _scale = 1;
    _seed = 0;
    return self;
}

- (NSArray *)emitterCells { return _emitterCells; }
- (void)setEmitterCells:(NSArray *)cells { _emitterCells = cells; }
- (float)birthRate { return _birthRate; }
- (void)setBirthRate:(float)rate { _birthRate = rate; }
- (float)lifetime { return _lifetime; }
- (void)setLifetime:(float)lifetime { _lifetime = lifetime; }
- (CGPoint)emitterPosition { return _emitterPosition; }
- (void)setEmitterPosition:(CGPoint)position { _emitterPosition = position; }
- (CGFloat)emitterZPosition { return _emitterZPosition; }
- (void)setEmitterZPosition:(CGFloat)z { _emitterZPosition = z; }
- (CGSize)emitterSize { return _emitterSize; }
- (void)setEmitterSize:(CGSize)size { _emitterSize = size; }
- (CGFloat)emitterDepth { return _emitterDepth; }
- (void)setEmitterDepth:(CGFloat)depth { _emitterDepth = depth; }
- (NSString *)emitterShape { return _emitterShape; }
- (void)setEmitterShape:(NSString *)shape { _emitterShape = shape; }
- (NSString *)emitterMode { return _emitterMode; }
- (void)setEmitterMode:(NSString *)mode { _emitterMode = mode; }
- (NSString *)renderMode { return _renderMode; }
- (void)setRenderMode:(NSString *)mode { _renderMode = mode; }
- (BOOL)preservesDepth { return _preservesDepth; }
- (void)setPreservesDepth:(BOOL)flag { _preservesDepth = flag; }
- (float)velocity { return _velocity; }
- (void)setVelocity:(float)velocity { _velocity = velocity; }
- (float)scale { return _scale; }
- (void)setScale:(float)scale { _scale = scale; }
- (float)spin { return _spin; }
- (void)setSpin:(float)spin { _spin = spin; }
- (unsigned int)seed { return _seed; }
- (void)setSeed:(unsigned int)seed { _seed = seed; }

@end

// --- CAMetalLayer --------------------------------------------------------
//
// nextDrawable vends a real drawable backed by a host
// render target (Metal bridge index 1022): the guest
// Metal encoder draws into its texture and present
// copies the pixels into this layer's host mirror.
// With no device set (or the GPU bridge unavailable)
// nextDrawable returns nil, so Metal apps fall back
// instead of dying mid-frame.

long IOSGuestMetalBridge(long op, long a, long b, long c, long d, long e, long f);
Class objc_getClass(const char *name);

enum {
    GQMetalNextDrawable = 8,
    GQMetalDrawableTexture = 13,
};

@protocol GQMetalTexture
- (void)gm_setHostId:(unsigned long long)hostId
               width:(NSUInteger)width
              height:(NSUInteger)height;
@end

@implementation CAMetalLayer

- (NSInteger)gu_kind {
    return 9;
}

- (id)init {
    self = [super init];
    if (!self) {
        return nil;
    }
    _framebufferOnly = YES;
    _presentsWithTransaction = NO;
    _allowsNextDrawableTimeout = YES;
    return self;
}

- (id)device { return _device; }
- (void)setDevice:(id)device { _device = device; }
- (NSInteger)pixelFormat { return _pixelFormat; }
- (void)setPixelFormat:(NSInteger)format { _pixelFormat = format; }
- (BOOL)framebufferOnly { return _framebufferOnly; }
- (void)setFramebufferOnly:(BOOL)flag { _framebufferOnly = flag; }
- (CGSize)drawableSize { return _drawableSize; }
- (void)setDrawableSize:(CGSize)size { _drawableSize = size; }
- (BOOL)presentsWithTransaction { return _presentsWithTransaction; }
- (void)setPresentsWithTransaction:(BOOL)flag { _presentsWithTransaction = flag; }
- (BOOL)allowsNextDrawableTimeout { return _allowsNextDrawableTimeout; }
- (void)setAllowsNextDrawableTimeout:(BOOL)flag { _allowsNextDrawableTimeout = flag; }
- (CGColorSpaceRef)colorspace { return _colorspace; }
- (void)setColorspace:(CGColorSpaceRef)colorspace { _colorspace = colorspace; }

- (id)nextDrawable {
    if (!_device) {
        return nil;
    }
    CGSize size = _drawableSize;
    if (size.width <= 0 || size.height <= 0) {
        CGFloat scale = [self contentsScale];
        if (scale <= 0) {
            scale = 1;
        }
        size.width = _bounds.size.width * scale;
        size.height = _bounds.size.height * scale;
    }
    long w = (long)(size.width + 0.5);
    long h = (long)(size.height + 0.5);
    if (w <= 0 || h <= 0) {
        return nil;
    }
    long did = IOSGuestMetalBridge(GQMetalNextDrawable, (long)self, w, h, 0, 0, 0);
    if (did == 0) {
        return nil;
    }
    CAMetalDrawable *drawable = [[CAMetalDrawable alloc] init];
    drawable->_hostId = (unsigned long long)did;
    drawable->_textureId =
        (unsigned long long)IOSGuestMetalBridge(GQMetalDrawableTexture, did, 0, 0, 0, 0, 0);
    drawable->_width = (NSUInteger)w;
    drawable->_height = (NSUInteger)h;
    return drawable;
}

@end

@implementation CAMetalDrawable

- (unsigned long long)gm_hostId {
    return _hostId;
}

- (id)texture {
    if (!_texture) {
        Class textureClass = objc_getClass("MTLTexture");
        if (!textureClass) {
            return nil;
        }
        id texture = [[textureClass alloc] init];
        [(id<GQMetalTexture>)texture gm_setHostId:_textureId width:_width height:_height];
        _texture = texture;
    }
    return _texture;
}

- (void)present {
    // Presentation rides the command buffer's present
    // entry; a bare present with no encoded frame is a
    // no-op here.
}

@end

// --- Zero-method shells --------------------------------------------------
//
// The class exists so apps pass class probes; no
// behavior is implemented.

@implementation CAEAGLLayer
@end

@implementation CAEDRMetadata
@end

@implementation CARenderer
@end

// --- CADisplayLink ---------------------------------------------------------
//
// Registered links fire once per host frame render: the
// bridge ticks them before each frame draw with the
// current media time.

@implementation CADisplayLink

+ (CADisplayLink *)displayLinkWithTarget:(id)target selector:(SEL)selector {
    CADisplayLink *link = [[CADisplayLink alloc] init];
    link->_target = target;
    link->_selector = selector;
    link->_duration = 1.0 / 60.0;
    link->_paused = NO;
    link->_preferredFramesPerSecond = 0;
    link->_registered = NO;
    return link;
}

- (void)addToRunLoop:(id)runLoop forMode:(NSString *)mode {
    _registered = YES;
    IOSGuestDisplayLinkSet(self, _paused ? 1 : 0, 1);
}

- (void)removeFromRunLoop:(id)runLoop forMode:(NSString *)mode {
    _registered = NO;
    IOSGuestDisplayLinkSet(self, _paused ? 1 : 0, 0);
}

- (void)invalidate {
    _registered = NO;
    IOSGuestDisplayLinkSet(self, 1, 0);
}

- (void)gu_fire:(CFTimeInterval)timestamp {
    _timestamp = timestamp;
    _targetTimestamp = timestamp + _duration;
    if (_target && _selector &&
        [_target respondsToSelector:_selector]) {
        [_target performSelector:_selector withObject:self];
    }
}

- (CFTimeInterval)timestamp {
    return _timestamp;
}

- (CFTimeInterval)targetTimestamp {
    return _targetTimestamp;
}

- (CFTimeInterval)duration {
    return _duration;
}

- (BOOL)isPaused {
    return _paused;
}

- (void)setPaused:(BOOL)paused {
    _paused = paused;
    if (_registered) {
        IOSGuestDisplayLinkSet(self, paused ? 1 : 0, 1);
    }
}

- (NSInteger)preferredFramesPerSecond {
    return _preferredFramesPerSecond;
}

- (void)setPreferredFramesPerSecond:(NSInteger)fps {
    _preferredFramesPerSecond = fps;
    if (fps > 0) {
        _duration = 1.0 / (CFTimeInterval)fps;
    }
}

@end
