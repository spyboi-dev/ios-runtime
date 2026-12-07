// GuestUIKit implementation: slice 1 of the guest UIKit
// dylib. Behavior ports the Wave 2 host UIKit surface
// (crates/uikit/src/wave2/) into guest code: the same
// defaults, color values, font metrics, symbol sizes, and
// sizing rules, computed from guest object state. Every
// mutation mirrors to the host presentation tree through
// the IOSGuest* bridge functions so rendering, hit-testing,
// and touch delivery keep working host-side.
//
// Freestanding: no libc imports beyond the memory functions
// the guest libSystem provides; a bump arena stands in for
// malloc. Objects are never freed (the host owns guest
// object lifetimes), so setters simply replace pointers.
#import "GuestUIKit.h"
#import "GuestFontMetrics.h"

// The QuartzCore guest slice binds a view's layer through
// these entry points; the CALayer class itself resolves
// at runtime so UIKit keeps no link dependency on
// QuartzCore.
Class objc_getClass(const char *name);

@protocol GUViewLayerBinding
- (void)gu_bindToView:(UIView *)view;
- (void)gu_syncAffineTransform:(CGAffineTransform)transform;
- (void)gu_setMasksToBoundsFromView:(BOOL)masks;
- (void)gu_viewSizeChanged;
@end

// CoreGraphics entry points the color setters use. These
// bind to host C functions at load, like any guest import.
typedef struct CGContext *CGContextRef;
CGContextRef UIGraphicsGetCurrentContext(void);
void CGContextSetRGBFillColor(CGContextRef context, double r, double g,
                              double b, double a);
void CGContextSetRGBStrokeColor(CGContextRef context, double r, double g,
                                double b, double a);

#define GU_ARENA_SIZE (256 * 1024)
static unsigned char gu_arena[GU_ARENA_SIZE];
static NSUInteger gu_arena_next = 0;

static void *gu_alloc(NSUInteger size) {
    NSUInteger aligned = (gu_arena_next + 15) & ~(NSUInteger)15;
    if (aligned + size > GU_ARENA_SIZE) {
        return (void *)0;
    }
    gu_arena_next = aligned + size;
    return gu_arena + aligned;
}

static double gu_clamp01(double value) {
    if (value < 0) {
        return 0;
    }
    if (value > 1) {
        return 1;
    }
    return value;
}

static double gu_abs(double value) {
    return value < 0 ? -value : value;
}

static CGFloat gu_ceil(CGFloat value) {
    long long whole = (long long)value;
    if ((CGFloat)whole == value) {
        return value;
    }
    return value > 0 ? (CGFloat)(whole + 1) : (CGFloat)whole;
}

static BOOL gu_rect_equal(CGRect a, CGRect b) {
    return a.origin.x == b.origin.x && a.origin.y == b.origin.y &&
           a.size.width == b.size.width && a.size.height == b.size.height;
}

// --- Font metrics ---------------------------------------------
//
// The host text stack derives UIFont metrics from DejaVuSans
// through fontdue: ascent/descent/line height from hhea,
// cap/x height from the 'H'/'x' glyph boxes, advances from
// hmtx. GuestFontMetrics.h carries the same tables, so
// guest measurements agree with host rendering.

static double gu_font_scale(UIFont *font) {
    return [font pointSize] / (double)GUEST_FONT_UNITS_PER_EM;
}

static double gu_font_advance(UIFont *font, unsigned int codepoint) {
    if ([font pointSize] <= 0) {
        return 0;
    }
    if (font->_mono) {
        return 0.6 * [font pointSize];
    }
    if (font->_monoDigits && codepoint >= '0' && codepoint <= '9') {
        codepoint = '0';
    }
    unsigned int advance = codepoint < 0x3000
        ? guest_font_advances[codepoint]
        : GUEST_FONT_NOTDEF_ADVANCE;
    return (double)advance * gu_font_scale(font);
}

// Decode one codepoint from UTF-16 units at `index`;
// returns the codepoint and advances `index` past it.
static unsigned int gu_next_codepoint(NSString *text, NSUInteger *index) {
    unichar unit = [text characterAtIndex:*index];
    (*index)++;
    if (unit >= 0xd800 && unit <= 0xdbff && *index < [text length]) {
        unichar low = [text characterAtIndex:*index];
        if (low >= 0xdc00 && low <= 0xdfff) {
            (*index)++;
            return 0x10000 + ((unsigned int)(unit - 0xd800) << 10) +
                   (unsigned int)(low - 0xdc00);
        }
    }
    return unit;
}

static double gu_measure_line(UIFont *font, NSString *text) {
    if (!text || !font) {
        return 0;
    }
    double width = 0;
    NSUInteger index = 0;
    NSUInteger length = [text length];
    while (index < length) {
        unsigned int codepoint = gu_next_codepoint(text, &index);
        if (codepoint == '\n') {
            continue;
        }
        width += gu_font_advance(font, codepoint);
    }
    return width;
}

// Word-wrap measurement: returns the size the text needs at
// `maxWidth` (<= 0 means unbounded), honoring an explicit
// line cap (0 means unlimited). Paragraphs split on \n;
// words split on spaces; a word wider than the line breaks
// by character.
static CGSize gu_measure_wrapped(UIFont *font, NSString *text, CGFloat maxWidth,
                                 NSInteger maxLines) {
    if (!font) {
        return CGSizeMake(0, 0);
    }
    CGFloat lineHeight = [font lineHeight];
    if (!text || [text length] == 0) {
        return CGSizeMake(0, lineHeight);
    }
    NSArray *paragraphs = [text componentsSeparatedByString:@"\n"];
    CGFloat widest = 0;
    NSInteger lines = 0;
    for (NSUInteger p = 0; p < [paragraphs count]; p++) {
        NSString *paragraph = [paragraphs objectAtIndex:p];
        NSArray *words = [paragraph componentsSeparatedByString:@" "];
        CGFloat lineWidth = 0;
        BOOL lineEmpty = YES;
        for (NSUInteger w = 0; w < [words count]; w++) {
            NSString *word = [words objectAtIndex:w];
            CGFloat wordWidth = gu_measure_line(font, word);
            CGFloat spaceWidth = lineEmpty ? 0 : gu_font_advance(font, ' ');
            if (maxWidth > 0 && !lineEmpty &&
                lineWidth + spaceWidth + wordWidth > maxWidth) {
                lines++;
                if (lineWidth > widest) {
                    widest = lineWidth;
                }
                lineWidth = 0;
                lineEmpty = YES;
                spaceWidth = 0;
            }
            if (maxWidth > 0 && wordWidth > maxWidth) {
                // Break the long word by character.
                NSUInteger index = 0;
                NSUInteger length = [word length];
                CGFloat piece = lineEmpty ? 0 : lineWidth + spaceWidth;
                while (index < length) {
                    unsigned int codepoint = gu_next_codepoint(word, &index);
                    CGFloat advance = gu_font_advance(font, codepoint);
                    if (piece > 0 && piece + advance > maxWidth) {
                        lines++;
                        if (piece > widest) {
                            widest = piece;
                        }
                        piece = 0;
                    }
                    piece += advance;
                }
                lineWidth = piece;
                lineEmpty = NO;
            } else {
                lineWidth += spaceWidth + wordWidth;
                lineEmpty = NO;
            }
        }
        lines++;
        if (lineWidth > widest) {
            widest = lineWidth;
        }
    }
    if (maxLines > 0 && lines > maxLines) {
        lines = maxLines;
    }
    if (lines < 1) {
        lines = 1;
    }
    return CGSizeMake(gu_ceil(widest), gu_ceil(lineHeight * (CGFloat)lines));
}

// --- Symbols --------------------------------------------------
//
// The host symbol renderer (Wave 2 draw_symbol) covers this
// name set; a trailing .fill selects the filled variant.
// Unknown names produce no image, matching the host.

static BOOL gu_symbol_known(NSString *name) {
    static const char *known[] = {
        "star", "heart", "plus", "minus", "equal", "xmark",
        "checkmark", "chevron.left", "chevron.compact.left",
        "chevron.right", "chevron.compact.right", "chevron.up",
        "chevron.compact.up", "chevron.down", "chevron.compact.down",
        "ellipsis", "arrow.left", "arrow.right", "arrow.up",
        "arrow.down", "arrow.up.right", "arrow.counterclockwise",
        "arrow.triangle.2.circlepath", "magnifyingglass", "gear",
        "gearshape", "person", "person.crop.circle", "house",
        "bell", "camera", "photo", "pencil", "trash",
    };
    NSString *base = name;
    if ([name hasSuffix:@".fill"]) {
        base = [name substringToIndex:[name length] - 5];
    }
    const char *utf8 = [base UTF8String];
    for (NSUInteger i = 0; i < sizeof(known) / sizeof(known[0]); i++) {
        const char *candidate = known[i];
        NSUInteger j = 0;
        while (candidate[j] && utf8[j] && candidate[j] == utf8[j]) {
            j++;
        }
        if (candidate[j] == 0 && utf8[j] == 0) {
            return YES;
        }
    }
    return NO;
}

static CGSize gu_symbol_aspect(NSString *name) {
    NSString *base = name;
    if ([name hasSuffix:@".fill"]) {
        base = [name substringToIndex:[name length] - 5];
    }
    if ([base isEqualToString:@"chevron.left"] ||
        [base isEqualToString:@"chevron.right"] ||
        [base isEqualToString:@"chevron.compact.left"] ||
        [base isEqualToString:@"chevron.compact.right"]) {
        return CGSizeMake(0.55, 1.0);
    }
    if ([base isEqualToString:@"chevron.up"] ||
        [base isEqualToString:@"chevron.down"] ||
        [base isEqualToString:@"chevron.compact.up"] ||
        [base isEqualToString:@"chevron.compact.down"]) {
        return CGSizeMake(1.0, 0.55);
    }
    if ([base isEqualToString:@"ellipsis"]) {
        return CGSizeMake(1.6, 1.0);
    }
    if ([base isEqualToString:@"arrow.left"] ||
        [base isEqualToString:@"arrow.right"]) {
        return CGSizeMake(1.3, 1.0);
    }
    if ([base isEqualToString:@"arrow.up"] ||
        [base isEqualToString:@"arrow.down"]) {
        return CGSizeMake(1.0, 1.3);
    }
    if ([base isEqualToString:@"minus"] || [base isEqualToString:@"equal"]) {
        return CGSizeMake(1.2, 1.0);
    }
    return CGSizeMake(1.0, 1.0);
}

static double gu_symbol_scale_factor(NSInteger scale) {
    if (scale == 1) {
        return 0.75;
    }
    if (scale == 3) {
        return 1.25;
    }
    return 1.0;
}

// --- Color helpers --------------------------------------------

static UIColor *gu_color_rgb(double r, double g, double b, double a) {
    return [UIColor colorWithRed:r green:g blue:b alpha:a];
}

static UIColor *gu_color_rgb255(int r, int g, int b, double a) {
    return gu_color_rgb(r / 255.0, g / 255.0, b / 255.0, a);
}

static UIColor *gu_color_dynamic(UIColor *light, UIColor *dark) {
    UIColor *result = [[UIColor alloc] init];
    if (!result) {
        return light;
    }
    [light getRed:&result->_r green:&result->_g blue:&result->_b alpha:&result->_a];
    [dark getRed:&result->_darkR green:&result->_darkG
             blue:&result->_darkB alpha:&result->_darkA];
    result->_isDynamic = YES;
    return result;
}

static void gu_bridge_color(id view, UIColor *color, BOOL isBackground) {
    double r = 0, g = 0, b = 0, a = 0;
    NSInteger has = 0;
    if (color && [color getRed:&r green:&g blue:&b alpha:&a]) {
        has = 1;
    }
    if (isBackground) {
        IOSGuestViewSetBackgroundColor(view, r, g, b, a, has);
    } else {
        IOSGuestLabelSetTextColor(view, r, g, b, a, has);
    }
}

static CGFloat gu_clamp(CGFloat value, CGFloat low, CGFloat high) {
    if (value < low) {
        return low;
    }
    if (value > high) {
        return high;
    }
    return value;
}

// Split a color into bridge components.
static void gu_color_parts(UIColor *color, double *r, double *g, double *b,
                           double *a, NSInteger *has) {
    *r = 0;
    *g = 0;
    *b = 0;
    *a = 0;
    *has = 0;
    if (color && [color getRed:r green:g blue:b alpha:a]) {
        *has = 1;
    }
}

// Font bridge parts (size, weight, italic, mono).
static void gu_font_parts(UIFont *font, double *size, double *weight,
                          NSInteger *italic, NSInteger *mono) {
    *size = 17;
    *weight = 0;
    *italic = 0;
    *mono = 0;
    if (!font) {
        return;
    }
    *size = [font pointSize];
    *weight = font->_weight;
    *italic = font->_italic ? 1 : 0;
    *mono = font->_mono ? 1 : 0;
}

// Copy any string object (guest or host NSString) into a new
// guest NSMutableString, walking UTF-16 units.
static NSMutableString *gu_copy_string(NSString *source) {
    NSMutableString *copy = [NSMutableString string];
    if (!source) {
        return copy;
    }
    NSUInteger length = [source length];
    unichar buffer[128];
    NSUInteger index = 0;
    while (index < length) {
        NSUInteger chunk = length - index;
        if (chunk > 128) {
            chunk = 128;
        }
        [source getCharacters:buffer range:NSMakeRange(index, chunk)];
        [copy appendString:[NSString stringWithCharacters:buffer length:chunk]];
        index += chunk;
    }
    return copy;
}

// Count of code points (the host's char index space) in the
// first `utf16` UTF-16 units of a string.
static NSUInteger gu_chars_for_utf16(NSString *text, NSUInteger utf16) {
    NSUInteger length = [text length];
    if (utf16 > length) {
        utf16 = length;
    }
    NSUInteger chars = 0;
    NSUInteger index = 0;
    while (index < utf16) {
        unichar unit = [text characterAtIndex:index];
        index += 1;
        if (unit >= 0xD800 && unit <= 0xDBFF && index < utf16) {
            index += 1;
        }
        chars += 1;
    }
    return chars;
}

// UTF-16 units covering the first `chars` code points.
static NSUInteger gu_utf16_for_chars(NSString *text, NSUInteger chars) {
    NSUInteger length = [text length];
    NSUInteger index = 0;
    NSUInteger seen = 0;
    while (index < length && seen < chars) {
        unichar unit = [text characterAtIndex:index];
        index += 1;
        if (unit >= 0xD800 && unit <= 0xDBFF && index < length) {
            index += 1;
        }
        seen += 1;
    }
    return index;
}

// Clamp a range to the string length.
static NSRange gu_clamp_range(NSRange range, NSUInteger length) {
    if (range.location > length) {
        range.location = length;
    }
    if (range.length > length - range.location) {
        range.length = length - range.location;
    }
    return range;
}

// The mirror kind for a view instance, by class.
static NSInteger gu_view_kind(UIView *view) {
    if ([view isKindOfClass:[UIWindow class]]) {
        return 4;
    }
    if ([view isKindOfClass:[UIButton class]]) {
        return 2;
    }
    if ([view isKindOfClass:[UILabel class]]) {
        return 1;
    }
    if ([view isKindOfClass:[UIImageView class]]) {
        return 3;
    }
    if ([view isKindOfClass:[UISwitch class]]) {
        return 15;
    }
    if ([view isKindOfClass:[UISlider class]]) {
        return 16;
    }
    if ([view isKindOfClass:[UIStepper class]]) {
        return 17;
    }
    if ([view isKindOfClass:[UISegmentedControl class]]) {
        return 18;
    }
    if ([view isKindOfClass:[UIProgressView class]]) {
        return 19;
    }
    if ([view isKindOfClass:[UIActivityIndicatorView class]]) {
        return 20;
    }
    if ([view isKindOfClass:[UITextField class]]) {
        return 21;
    }
    if ([view isKindOfClass:[UITextView class]]) {
        return 22;
    }
    if ([view isKindOfClass:[UIStackView class]]) {
        return 23;
    }
    if ([view isKindOfClass:[UIPickerView class]]) {
        return 24;
    }
    if ([view isKindOfClass:[UIControl class]]) {
        return 5;
    }
    if ([view isKindOfClass:[UITableViewCell class]]) {
        return 8;
    }
    if ([view isKindOfClass:[UICollectionViewCell class]]) {
        return 10;
    }
    if ([view isKindOfClass:[UICollectionReusableView class]]) {
        return 11;
    }
    if ([view isKindOfClass:[UITableView class]]) {
        return 7;
    }
    if ([view isKindOfClass:[UICollectionView class]]) {
        return 9;
    }
    if ([view isKindOfClass:[UINavigationBar class]]) {
        return 12;
    }
    if ([view isKindOfClass:[UITabBar class]]) {
        return 13;
    }
    if ([view isKindOfClass:[UIToolbar class]]) {
        return 14;
    }
    if ([view isKindOfClass:[UIScrollView class]]) {
        return 6;
    }
    return 0;
}

static id gu_first_responder = nil;

// Auto Layout solver (slice 2): linear per-axis solving for
// equality constraints plus inequality clamps. Defined
// after the UIView implementation.
static void gu_solve_constraints(void);
static void gu_install_constraint(NSLayoutConstraint *constraint);
static void gu_uninstall_constraint(NSLayoutConstraint *constraint);

// --- UIResponder ----------------------------------------------

@implementation UIResponder

- (UIResponder *)nextResponder {
    return nil;
}

- (BOOL)canBecomeFirstResponder {
    return NO;
}

- (BOOL)becomeFirstResponder {
    if (![self canBecomeFirstResponder]) {
        return NO;
    }
    gu_first_responder = self;
    return YES;
}

- (BOOL)canResignFirstResponder {
    return YES;
}

- (BOOL)resignFirstResponder {
    if (gu_first_responder == self) {
        gu_first_responder = nil;
    }
    return YES;
}

- (BOOL)isFirstResponder {
    return gu_first_responder == self;
}

- (id)targetForAction:(SEL)action withSender:(id)sender {
    if ([self respondsToSelector:action]) {
        return self;
    }
    return [[self nextResponder] targetForAction:action withSender:sender];
}

- (void)touchesBegan:(NSSet *)touches withEvent:(UIEvent *)event {
}

- (void)touchesMoved:(NSSet *)touches withEvent:(UIEvent *)event {
}

- (void)touchesEnded:(NSSet *)touches withEvent:(UIEvent *)event {
}

- (void)touchesCancelled:(NSSet *)touches withEvent:(UIEvent *)event {
}

- (UIView *)inputView {
    return nil;
}

- (UIView *)inputAccessoryView {
    return nil;
}

@end

// --- UIView ---------------------------------------------------

@implementation UIView

- (id)init {
    return [self initWithFrame:CGRectMake(0, 0, 0, 0)];
}

- (id)initWithFrame:(CGRect)frame {
    self = [super init];
    if (!self) {
        return nil;
    }
    _frame = frame;
    _boundsOrigin = CGPointMake(0, 0);
    _alpha = 1.0;
    _hidden = NO;
    _tag = 0;
    _backgroundColor = nil;
    _superview = nil;
    _subviews = [NSMutableArray array];
    _clipsToBounds = NO;
    _userInteractionEnabled = YES;
    _contentMode = UIViewContentModeScaleToFill;
    _huggingHorizontal = 250;
    _huggingVertical = 250;
    _compressionHorizontal = 750;
    _compressionVertical = 750;
    _opaque = YES;
    _autoresizingMask = UIViewAutoresizingNone;
    _autoresizesSubviews = YES;
    _translatesAutoresizingMaskIntoConstraints = YES;
    _tintColor = nil;
    _tintAdjustmentMode = 0;
    _transform = CGAffineTransformIdentity;
    _layoutMargins = UIEdgeInsetsMake(8, 16, 8, 16);
    _preservesSuperviewLayoutMargins = NO;
    _gestureRecognizers = nil;
    _constraints = nil;
    _multipleTouchEnabled = NO;
    _exclusiveTouch = NO;
    _semanticContentAttribute = 0;
    _needsDisplay = YES;
    IOSGuestViewCreated(self, gu_view_kind(self), frame.origin.x,
                        frame.origin.y, frame.size.width, frame.size.height);
    return self;
}

- (CGRect)frame {
    return _frame;
}

- (void)setFrame:(CGRect)frame {
    if (gu_rect_equal(_frame, frame)) {
        _frame = frame;
        return;
    }
    CGSize oldSize = _frame.size;
    _frame = frame;
    IOSGuestViewSetFrame(self, frame.origin.x, frame.origin.y,
                         frame.size.width, frame.size.height);
    if (_layer &&
        (oldSize.width != frame.size.width || oldSize.height != frame.size.height)) {
        [(id<GUViewLayerBinding>)_layer gu_viewSizeChanged];
    }
    [self setNeedsDisplay];
    if (_autoresizesSubviews &&
        (oldSize.width != frame.size.width || oldSize.height != frame.size.height)) {
        [self gu_autoresizeSubviewsFromSize:oldSize];
    }
    [self setNeedsLayout];
    gu_solve_constraints();
}

- (CGRect)bounds {
    return CGRectMake(_boundsOrigin.x, _boundsOrigin.y,
                      _frame.size.width, _frame.size.height);
}

- (void)setBounds:(CGRect)bounds {
    _boundsOrigin = bounds.origin;
    if (bounds.size.width != _frame.size.width ||
        bounds.size.height != _frame.size.height) {
        CGPoint center = [self center];
        _frame.size = bounds.size;
        _frame.origin = CGPointMake(center.x - bounds.size.width / 2,
                                    center.y - bounds.size.height / 2);
        IOSGuestViewSetFrame(self, _frame.origin.x, _frame.origin.y,
                             _frame.size.width, _frame.size.height);
    }
    if (_layer) {
        IOSGuestLayerSetBounds(_layer, bounds.origin.x, bounds.origin.y,
                               bounds.size.width, bounds.size.height);
    }
    [self setNeedsDisplay];
}

- (CGPoint)center {
    return CGPointMake(_frame.origin.x + _frame.size.width / 2,
                       _frame.origin.y + _frame.size.height / 2);
}

- (void)setCenter:(CGPoint)center {
    [self setFrame:CGRectMake(center.x - _frame.size.width / 2,
                              center.y - _frame.size.height / 2,
                              _frame.size.width, _frame.size.height)];
}

- (CGAffineTransform)transform {
    return _transform;
}

- (void)setTransform:(CGAffineTransform)transform {
    _transform = transform;
    IOSGuestViewSetTransform(self, transform.a, transform.b, transform.c,
                             transform.d, transform.tx, transform.ty);
    if (_layer) {
        [(id<GUViewLayerBinding>)_layer gu_syncAffineTransform:transform];
    }
    [self setNeedsDisplay];
}

- (CGFloat)alpha {
    return _alpha;
}

- (void)setAlpha:(CGFloat)alpha {
    _alpha = gu_clamp01(alpha);
    IOSGuestViewSetAlpha(self, _alpha);
}

- (BOOL)isHidden {
    return _hidden;
}

- (void)setHidden:(BOOL)hidden {
    _hidden = hidden;
    IOSGuestViewSetHidden(self, hidden ? 1 : 0);
    if ([_superview isKindOfClass:[UIStackView class]]) {
        [(UIStackView *)_superview layoutSubviews];
    }
}

- (NSInteger)tag {
    return _tag;
}

- (void)setTag:(NSInteger)tag {
    _tag = tag;
    IOSGuestViewSetTag(self, tag);
}

- (UIColor *)backgroundColor {
    return _backgroundColor;
}

- (void)setBackgroundColor:(UIColor *)color {
    _backgroundColor = color;
    gu_bridge_color(self, color, YES);
    [self setNeedsDisplay];
}

- (UIView *)superview {
    return _superview;
}

- (NSArray *)subviews {
    return [NSArray arrayWithArray:_subviews];
}

- (UIWindow *)window {
    UIView *view = self;
    while (view) {
        if ([view isKindOfClass:[UIWindow class]]) {
            return (UIWindow *)view;
        }
        view = view->_superview;
    }
    return nil;
}

- (UIResponder *)nextResponder {
    if (_superview) {
        return _superview;
    }
    return nil;
}

- (void)gu_detachFromSuperview {
    if (!_superview) {
        return;
    }
    UIView *parent = _superview;
    [self willMoveToSuperview:nil];
    [parent->_subviews removeObject:self];
    _superview = nil;
    IOSGuestViewRemoveFromSuperview(self);
    [self didMoveToSuperview];
}

- (void)addSubview:(UIView *)view {
    [self insertSubview:view atIndex:(NSInteger)[_subviews count]];
}

- (void)insertSubview:(UIView *)view atIndex:(NSInteger)index {
    if (!view || view == self) {
        return;
    }
    [view gu_detachFromSuperview];
    [view willMoveToSuperview:self];
    if (index < 0) {
        index = 0;
    }
    if (index > (NSInteger)[_subviews count]) {
        index = (NSInteger)[_subviews count];
    }
    [_subviews insertObject:view atIndex:(NSUInteger)index];
    view->_superview = self;
    IOSGuestViewInsertSubview(self, view, index);
    [self didAddSubview:view];
    [view didMoveToSuperview];
    [self setNeedsLayout];
}

- (void)insertSubview:(UIView *)view belowSubview:(UIView *)siblingSubview {
    NSInteger index = (NSInteger)[_subviews indexOfObject:siblingSubview];
    if (index == (NSInteger)NSNotFound) {
        [self addSubview:view];
        return;
    }
    [self insertSubview:view atIndex:index];
}

- (void)insertSubview:(UIView *)view aboveSubview:(UIView *)siblingSubview {
    NSInteger index = (NSInteger)[_subviews indexOfObject:siblingSubview];
    if (index == (NSInteger)NSNotFound) {
        [self addSubview:view];
        return;
    }
    [self insertSubview:view atIndex:index + 1];
}

- (void)bringSubviewToFront:(UIView *)view {
    if (![_subviews containsObject:view]) {
        return;
    }
    [_subviews removeObject:view];
    [_subviews addObject:view];
    IOSGuestViewAddSubview(self, view);
}

- (void)sendSubviewToBack:(UIView *)view {
    if (![_subviews containsObject:view]) {
        return;
    }
    [_subviews removeObject:view];
    [_subviews insertObject:view atIndex:0];
    IOSGuestViewInsertSubview(self, view, 0);
}

- (void)exchangeSubviewAtIndex:(NSInteger)index1 withSubviewAtIndex:(NSInteger)index2 {
    NSUInteger count = [_subviews count];
    if (index1 < 0 || index2 < 0 || (NSUInteger)index1 >= count ||
        (NSUInteger)index2 >= count) {
        return;
    }
    id first = [_subviews objectAtIndex:(NSUInteger)index1];
    id second = [_subviews objectAtIndex:(NSUInteger)index2];
    [_subviews replaceObjectAtIndex:(NSUInteger)index1 withObject:second];
    [_subviews replaceObjectAtIndex:(NSUInteger)index2 withObject:first];
    IOSGuestViewInsertSubview(self, second, index1);
    IOSGuestViewInsertSubview(self, first, index2);
}

- (void)removeFromSuperview {
    [self gu_detachFromSuperview];
}

- (BOOL)isDescendantOfView:(UIView *)view {
    UIView *current = self;
    while (current) {
        if (current == view) {
            return YES;
        }
        current = current->_superview;
    }
    return NO;
}

- (UIView *)viewWithTag:(NSInteger)tag {
    if (_tag == tag) {
        return self;
    }
    for (NSUInteger i = 0; i < [_subviews count]; i++) {
        UIView *found = [[_subviews objectAtIndex:i] viewWithTag:tag];
        if (found) {
            return found;
        }
    }
    return nil;
}

- (void)didAddSubview:(UIView *)subview {
}

- (void)willRemoveSubview:(UIView *)subview {
}

- (void)willMoveToSuperview:(UIView *)newSuperview {
}

- (void)didMoveToSuperview {
}

- (void)willMoveToWindow:(UIWindow *)newWindow {
}

- (void)didMoveToWindow {
}

- (CGPoint)gu_originInWindow {
    CGFloat x = 0;
    CGFloat y = 0;
    UIView *view = self;
    while (view && ![view isKindOfClass:[UIWindow class]]) {
        x += view->_frame.origin.x - view->_boundsOrigin.x;
        y += view->_frame.origin.y - view->_boundsOrigin.y;
        view = view->_superview;
    }
    return CGPointMake(x, y);
}

- (CGPoint)convertPoint:(CGPoint)point toView:(UIView *)view {
    CGPoint mine = [self gu_originInWindow];
    CGPoint windowPoint = CGPointMake(point.x + mine.x, point.y + mine.y);
    if (!view) {
        return windowPoint;
    }
    CGPoint theirs = [view gu_originInWindow];
    return CGPointMake(windowPoint.x - theirs.x, windowPoint.y - theirs.y);
}

- (CGPoint)convertPoint:(CGPoint)point fromView:(UIView *)view {
    if (!view) {
        CGPoint mine = [self gu_originInWindow];
        return CGPointMake(point.x - mine.x, point.y - mine.y);
    }
    return [view convertPoint:point toView:self];
}

- (CGRect)convertRect:(CGRect)rect toView:(UIView *)view {
    CGPoint origin = [self convertPoint:rect.origin toView:view];
    return CGRectMake(origin.x, origin.y, rect.size.width, rect.size.height);
}

- (CGRect)convertRect:(CGRect)rect fromView:(UIView *)view {
    CGPoint origin = [self convertPoint:rect.origin fromView:view];
    return CGRectMake(origin.x, origin.y, rect.size.width, rect.size.height);
}

- (BOOL)pointInside:(CGPoint)point withEvent:(UIEvent *)event {
    CGRect bounds = [self bounds];
    return point.x >= bounds.origin.x && point.y >= bounds.origin.y &&
           point.x < bounds.origin.x + bounds.size.width &&
           point.y < bounds.origin.y + bounds.size.height;
}

- (UIView *)hitTest:(CGPoint)point withEvent:(UIEvent *)event {
    if (_hidden || _alpha < 0.01 || !_userInteractionEnabled) {
        return nil;
    }
    if (![self pointInside:point withEvent:event]) {
        return nil;
    }
    for (NSInteger i = (NSInteger)[_subviews count] - 1; i >= 0; i--) {
        UIView *subview = [_subviews objectAtIndex:(NSUInteger)i];
        CGPoint local = [self convertPoint:point toView:subview];
        UIView *hit = [subview hitTest:local withEvent:event];
        if (hit) {
            return hit;
        }
    }
    return self;
}

- (CGSize)sizeThatFits:(CGSize)size {
    return [self bounds].size;
}

- (void)sizeToFit {
    CGSize size = [self sizeThatFits:CGSizeMake(0, 0)];
    CGRect frame = _frame;
    frame.size = size;
    [self setFrame:frame];
}

- (CGSize)intrinsicContentSize {
    return CGSizeMake(-1, -1);
}

- (CGSize)systemLayoutSizeFittingSize:(CGSize)targetSize {
    CGSize intrinsic = [self intrinsicContentSize];
    if (intrinsic.width >= 0 && intrinsic.height >= 0) {
        return intrinsic;
    }
    return [self sizeThatFits:targetSize];
}

- (CGFloat)contentHuggingPriorityForAxis:(NSInteger)axis {
    return axis == 1 ? _huggingVertical : _huggingHorizontal;
}

- (void)setContentHuggingPriority:(CGFloat)priority forAxis:(NSInteger)axis {
    if (axis == 1) {
        _huggingVertical = priority;
    } else {
        _huggingHorizontal = priority;
    }
    [self invalidateIntrinsicContentSize];
}

- (CGFloat)contentCompressionResistancePriorityForAxis:(NSInteger)axis {
    return axis == 1 ? _compressionVertical : _compressionHorizontal;
}

- (void)setContentCompressionResistancePriority:(CGFloat)priority forAxis:(NSInteger)axis {
    if (axis == 1) {
        _compressionVertical = priority;
    } else {
        _compressionHorizontal = priority;
    }
    [self invalidateIntrinsicContentSize];
}

- (void)invalidateIntrinsicContentSize {
    [self setNeedsLayout];
    if ([_superview isKindOfClass:[UIStackView class]]) {
        [(UIStackView *)_superview layoutSubviews];
    }
}

- (void)setNeedsLayout {
}

- (void)layoutIfNeeded {
    gu_solve_constraints();
    [self layoutSubviews];
    for (NSUInteger i = 0; i < [_subviews count]; i++) {
        [[_subviews objectAtIndex:i] layoutIfNeeded];
    }
}

- (void)layoutSubviews {
}

- (void)setNeedsDisplay {
    _needsDisplay = YES;
    IOSGuestViewSetNeedsDisplay(self);
}

- (void)setNeedsDisplayInRect:(CGRect)rect {
    [self setNeedsDisplay];
}

- (void)drawRect:(CGRect)rect {
}

- (BOOL)clipsToBounds {
    return _clipsToBounds;
}

- (void)setClipsToBounds:(BOOL)clips {
    _clipsToBounds = clips;
    // clipsToBounds is the layer's masksToBounds; route
    // through the layer so the host clip follows.
    CALayer *layer = [self layer];
    if (layer) {
        [(id<GUViewLayerBinding>)layer gu_setMasksToBoundsFromView:clips];
    }
}

- (BOOL)isUserInteractionEnabled {
    return _userInteractionEnabled;
}

- (void)setUserInteractionEnabled:(BOOL)enabled {
    _userInteractionEnabled = enabled;
}

- (BOOL)isMultipleTouchEnabled {
    return _multipleTouchEnabled;
}

- (void)setMultipleTouchEnabled:(BOOL)enabled {
    _multipleTouchEnabled = enabled;
}

- (BOOL)isExclusiveTouch {
    return _exclusiveTouch;
}

- (void)setExclusiveTouch:(BOOL)exclusive {
    _exclusiveTouch = exclusive;
}

- (UIViewContentMode)contentMode {
    return _contentMode;
}

- (void)setContentMode:(UIViewContentMode)mode {
    _contentMode = mode;
    [self setNeedsDisplay];
}

- (BOOL)isOpaque {
    return _opaque;
}

- (void)setOpaque:(BOOL)opaque {
    _opaque = opaque;
}

- (UIViewAutoresizing)autoresizingMask {
    return _autoresizingMask;
}

- (void)setAutoresizingMask:(UIViewAutoresizing)mask {
    _autoresizingMask = mask;
}

- (BOOL)autoresizesSubviews {
    return _autoresizesSubviews;
}

- (void)setAutoresizesSubviews:(BOOL)autoresizes {
    _autoresizesSubviews = autoresizes;
}

- (BOOL)translatesAutoresizingMaskIntoConstraints {
    return _translatesAutoresizingMaskIntoConstraints;
}

- (void)setTranslatesAutoresizingMaskIntoConstraints:(BOOL)translates {
    _translatesAutoresizingMaskIntoConstraints = translates;
}

// Basic autoresizing: flexible margins and dimensions share
// the size delta in proportion to their current extents.
- (void)gu_autoresizeSubviewsFromSize:(CGSize)oldSize {
    CGSize newSize = _frame.size;
    CGFloat dx = newSize.width - oldSize.width;
    CGFloat dy = newSize.height - oldSize.height;
    for (NSUInteger i = 0; i < [_subviews count]; i++) {
        UIView *subview = [_subviews objectAtIndex:i];
        NSUInteger mask = subview->_autoresizingMask;
        if (mask == UIViewAutoresizingNone) {
            continue;
        }
        CGRect frame = subview->_frame;
        CGFloat left = frame.origin.x;
        CGFloat right = oldSize.width - (frame.origin.x + frame.size.width);
        CGFloat top = frame.origin.y;
        CGFloat bottom = oldSize.height - (frame.origin.y + frame.size.height);
        CGFloat flexW = 0;
        if (mask & UIViewAutoresizingFlexibleLeftMargin) flexW += left;
        if (mask & UIViewAutoresizingFlexibleWidth) flexW += frame.size.width;
        if (mask & UIViewAutoresizingFlexibleRightMargin) flexW += right;
        if (flexW > 0 && dx != 0) {
            if (mask & UIViewAutoresizingFlexibleLeftMargin) {
                frame.origin.x += dx * (left / flexW);
            }
            if (mask & UIViewAutoresizingFlexibleWidth) {
                frame.size.width += dx * (frame.size.width / flexW);
            }
        }
        CGFloat flexH = 0;
        if (mask & UIViewAutoresizingFlexibleTopMargin) flexH += top;
        if (mask & UIViewAutoresizingFlexibleHeight) flexH += frame.size.height;
        if (mask & UIViewAutoresizingFlexibleBottomMargin) flexH += bottom;
        if (flexH > 0 && dy != 0) {
            if (mask & UIViewAutoresizingFlexibleTopMargin) {
                frame.origin.y += dy * (top / flexH);
            }
            if (mask & UIViewAutoresizingFlexibleHeight) {
                frame.size.height += dy * (frame.size.height / flexH);
            }
        }
        if (frame.size.width < 0) frame.size.width = 0;
        if (frame.size.height < 0) frame.size.height = 0;
        [subview setFrame:frame];
    }
}

- (UIColor *)tintColor {
    if (_tintColor) {
        return _tintColor;
    }
    if (_superview) {
        return [_superview tintColor];
    }
    return [UIColor systemBlueColor];
}

- (void)setTintColor:(UIColor *)color {
    _tintColor = color;
    double r = 0, g = 0, b = 0, a = 0;
    NSInteger has = 0;
    if (color && [color getRed:&r green:&g blue:&b alpha:&a]) {
        has = 1;
    }
    IOSGuestViewSetTintColor(self, r, g, b, a, has);
    [self tintColorDidChange];
    for (NSUInteger i = 0; i < [_subviews count]; i++) {
        [[_subviews objectAtIndex:i] tintColorDidChange];
    }
}

- (NSInteger)tintAdjustmentMode {
    return _tintAdjustmentMode;
}

- (void)setTintAdjustmentMode:(NSInteger)mode {
    _tintAdjustmentMode = mode;
}

- (void)tintColorDidChange {
}

- (UIEdgeInsets)layoutMargins {
    return _layoutMargins;
}

- (void)setLayoutMargins:(UIEdgeInsets)margins {
    _layoutMargins = margins;
}

- (UIEdgeInsets)directionalLayoutMargins {
    return _layoutMargins;
}

- (void)setDirectionalLayoutMargins:(UIEdgeInsets)margins {
    _layoutMargins = margins;
}

- (UIEdgeInsets)safeAreaInsets {
    return IOSGuestViewSafeAreaInsets(self);
}

- (BOOL)preservesSuperviewLayoutMargins {
    return _preservesSuperviewLayoutMargins;
}

- (void)setPreservesSuperviewLayoutMargins:(BOOL)preserves {
    _preservesSuperviewLayoutMargins = preserves;
}

- (NSArray *)gestureRecognizers {
    if (!_gestureRecognizers) {
        return nil;
    }
    return [NSArray arrayWithArray:_gestureRecognizers];
}

- (void)addGestureRecognizer:(UIGestureRecognizer *)recognizer {
    if (!recognizer) {
        return;
    }
    if (!_gestureRecognizers) {
        _gestureRecognizers = [NSMutableArray array];
    }
    [_gestureRecognizers addObject:recognizer];
    recognizer->_view = self;
    IOSGuestViewAddGesture(self, recognizer);
}

- (void)removeGestureRecognizer:(UIGestureRecognizer *)recognizer {
    [_gestureRecognizers removeObject:recognizer];
    if (recognizer && recognizer->_view == self) {
        recognizer->_view = nil;
    }
    IOSGuestViewRemoveGesture(self, recognizer);
}

- (NSArray *)constraints {
    if (!_constraints) {
        return [NSArray array];
    }
    return [NSArray arrayWithArray:_constraints];
}

- (void)addConstraint:(NSLayoutConstraint *)constraint {
    if (!constraint) {
        return;
    }
    if (!_constraints) {
        _constraints = [NSMutableArray array];
    }
    [_constraints addObject:constraint];
    constraint->_active = YES;
    gu_install_constraint(constraint);
    gu_solve_constraints();
}

- (void)addConstraints:(NSArray *)constraints {
    for (NSUInteger i = 0; i < [constraints count]; i++) {
        [self addConstraint:[constraints objectAtIndex:i]];
    }
}

- (void)removeConstraint:(NSLayoutConstraint *)constraint {
    [_constraints removeObject:constraint];
    if (constraint) {
        constraint->_active = NO;
        gu_uninstall_constraint(constraint);
    }
}

- (void)removeConstraints:(NSArray *)constraints {
    for (NSUInteger i = 0; i < [constraints count]; i++) {
        [self removeConstraint:[constraints objectAtIndex:i]];
    }
}

- (BOOL)endEditing:(BOOL)force {
    id responder = gu_first_responder;
    if (!responder || ![responder isKindOfClass:[UIView class]]) {
        return NO;
    }
    if (![(UIView *)responder isDescendantOfView:self]) {
        return NO;
    }
    if (!force && ![responder canResignFirstResponder]) {
        return NO;
    }
    return [responder resignFirstResponder];
}

- (NSString *)accessibilityLabel {
    return _accessibilityLabel;
}

- (void)setAccessibilityLabel:(NSString *)label {
    _accessibilityLabel = label;
}

- (NSString *)accessibilityHint {
    return _accessibilityHint;
}

- (void)setAccessibilityHint:(NSString *)hint {
    _accessibilityHint = hint;
}

- (NSString *)accessibilityValue {
    return _accessibilityValue;
}

- (void)setAccessibilityValue:(NSString *)value {
    _accessibilityValue = value;
}

- (NSString *)accessibilityIdentifier {
    return _accessibilityIdentifier;
}

- (void)setAccessibilityIdentifier:(NSString *)identifier {
    _accessibilityIdentifier = identifier;
}

- (UIAccessibilityTraits)accessibilityTraits {
    return _accessibilityTraits;
}

- (void)setAccessibilityTraits:(UIAccessibilityTraits)traits {
    _accessibilityTraits = traits;
}

- (BOOL)isAccessibilityElement {
    return _isAccessibilityElement;
}

- (void)setIsAccessibilityElement:(BOOL)element {
    _isAccessibilityElement = element;
}

- (BOOL)accessibilityElementsHidden {
    return _accessibilityElementsHidden;
}

- (void)setAccessibilityElementsHidden:(BOOL)hidden {
    _accessibilityElementsHidden = hidden;
}

- (NSString *)restorationIdentifier {
    return _restorationIdentifier;
}

- (void)setRestorationIdentifier:(NSString *)identifier {
    _restorationIdentifier = identifier;
}

- (NSInteger)semanticContentAttribute {
    return _semanticContentAttribute;
}

- (void)setSemanticContentAttribute:(NSInteger)attribute {
    _semanticContentAttribute = attribute;
}

+ (Class)layerClass {
    // Resolved at runtime: nil when the QuartzCore guest
    // image is absent, which keeps -layer returning nil
    // exactly as before the QuartzCore slice.
    return objc_getClass("CALayer");
}

- (CALayer *)layer {
    if (!_layer) {
        Class layerClass = [[self class] layerClass];
        if (!layerClass) {
            return nil;
        }
        CALayer *layer = [[layerClass alloc] init];
        if (!layer) {
            return nil;
        }
        _layer = layer;
        [(id<GUViewLayerBinding>)layer gu_bindToView:self];
    }
    return _layer;
}

@end

// --- UILabel --------------------------------------------------

@implementation UILabel

- (id)initWithFrame:(CGRect)frame {
    self = [super initWithFrame:frame];
    if (!self) {
        return nil;
    }
    _userInteractionEnabled = NO;
    _text = nil;
    _font = [UIFont systemFontOfSize:17];
    _textColor = [UIColor blackColor];
    _textAlignment = NSTextAlignmentLeft;
    _numberOfLines = 1;
    _lineBreakMode = NSLineBreakByTruncatingTail;
    _adjustsFontSizeToFitWidth = NO;
    _minimumScaleFactor = 0;
    _baselineAdjustment = 0;
    _highlightedTextColor = nil;
    _shadowColor = nil;
    _shadowOffset = CGSizeMake(0, -1);
    _highlighted = NO;
    _enabled = YES;
    _preferredMaxLayoutWidth = 0;
    IOSGuestLabelSetFont(self, [_font pointSize], _font->_weight,
                         _font->_italic ? 1 : 0, _font->_mono ? 1 : 0);
    gu_bridge_color(self, _textColor, NO);
    IOSGuestLabelSetAlignment(self, _textAlignment);
    IOSGuestLabelSetNumberOfLines(self, _numberOfLines);
    return self;
}

- (NSString *)text {
    return _text;
}

- (void)setText:(NSString *)text {
    _text = text;
    IOSGuestLabelSetText(self, text ? [text UTF8String] : "");
    [self setNeedsDisplay];
    [self invalidateIntrinsicContentSize];
}

- (UIFont *)font {
    return _font;
}

- (void)setFont:(UIFont *)font {
    if (!font) {
        font = [UIFont systemFontOfSize:17];
    }
    _font = font;
    IOSGuestLabelSetFont(self, [font pointSize], font->_weight,
                         font->_italic ? 1 : 0, font->_mono ? 1 : 0);
    [self setNeedsDisplay];
    [self invalidateIntrinsicContentSize];
}

- (UIColor *)textColor {
    return _textColor;
}

- (void)setTextColor:(UIColor *)color {
    _textColor = color;
    gu_bridge_color(self, color, NO);
    [self setNeedsDisplay];
}

- (NSTextAlignment)textAlignment {
    return _textAlignment;
}

- (void)setTextAlignment:(NSTextAlignment)alignment {
    _textAlignment = alignment;
    IOSGuestLabelSetAlignment(self, alignment);
    [self setNeedsDisplay];
}

- (NSInteger)numberOfLines {
    return _numberOfLines;
}

- (void)setNumberOfLines:(NSInteger)lines {
    _numberOfLines = lines < 0 ? 0 : lines;
    IOSGuestLabelSetNumberOfLines(self, _numberOfLines);
    [self setNeedsDisplay];
    [self invalidateIntrinsicContentSize];
}

- (NSLineBreakMode)lineBreakMode {
    return _lineBreakMode;
}

- (void)setLineBreakMode:(NSLineBreakMode)mode {
    _lineBreakMode = mode;
    [self setNeedsDisplay];
}

- (BOOL)adjustsFontSizeToFitWidth {
    return _adjustsFontSizeToFitWidth;
}

- (void)setAdjustsFontSizeToFitWidth:(BOOL)adjusts {
    _adjustsFontSizeToFitWidth = adjusts;
    [self setNeedsDisplay];
}

- (CGFloat)minimumScaleFactor {
    return _minimumScaleFactor;
}

- (void)setMinimumScaleFactor:(CGFloat)factor {
    _minimumScaleFactor = factor;
    [self setNeedsDisplay];
}

- (NSInteger)baselineAdjustment {
    return _baselineAdjustment;
}

- (void)setBaselineAdjustment:(NSInteger)adjustment {
    _baselineAdjustment = adjustment;
    [self setNeedsDisplay];
}

- (UIColor *)highlightedTextColor {
    return _highlightedTextColor;
}

- (void)setHighlightedTextColor:(UIColor *)color {
    _highlightedTextColor = color;
    [self setNeedsDisplay];
}

- (UIColor *)shadowColor {
    return _shadowColor;
}

- (void)setShadowColor:(UIColor *)color {
    _shadowColor = color;
    [self setNeedsDisplay];
}

- (CGSize)shadowOffset {
    return _shadowOffset;
}

- (void)setShadowOffset:(CGSize)offset {
    _shadowOffset = offset;
    [self setNeedsDisplay];
}

- (BOOL)isHighlighted {
    return _highlighted;
}

- (void)setHighlighted:(BOOL)highlighted {
    _highlighted = highlighted;
    [self setNeedsDisplay];
}

- (BOOL)isEnabled {
    return _enabled;
}

- (void)setEnabled:(BOOL)enabled {
    _enabled = enabled;
    [self setNeedsDisplay];
}

- (CGFloat)preferredMaxLayoutWidth {
    return _preferredMaxLayoutWidth;
}

- (void)setPreferredMaxLayoutWidth:(CGFloat)width {
    _preferredMaxLayoutWidth = width;
    [self invalidateIntrinsicContentSize];
}

- (NSAttributedString *)attributedText {
    return nil;
}

- (void)setAttributedText:(NSAttributedString *)text {
    // NSAttributedString lands with the TextKit slice; keep
    // the plain string so the label still shows its text.
    if (text && [text respondsToSelector:@selector(string)]) {
        [self setText:[(id)text string]];
    } else {
        [self setText:nil];
    }
}

- (CGSize)sizeThatFits:(CGSize)size {
    CGFloat maxWidth = size.width;
    if (_numberOfLines == 1 && maxWidth <= 0) {
        return CGSizeMake(gu_ceil(gu_measure_line(_font, _text)),
                          gu_ceil([_font lineHeight]));
    }
    NSInteger cap = _numberOfLines == 0 ? 0 : _numberOfLines;
    return gu_measure_wrapped(_font, _text, maxWidth, cap);
}

- (CGSize)intrinsicContentSize {
    if (_preferredMaxLayoutWidth > 0) {
        NSInteger cap = _numberOfLines == 0 ? 0 : _numberOfLines;
        return gu_measure_wrapped(_font, _text, _preferredMaxLayoutWidth, cap);
    }
    if (_numberOfLines == 1) {
        return CGSizeMake(gu_ceil(gu_measure_line(_font, _text)),
                          gu_ceil([_font lineHeight]));
    }
    NSInteger cap = _numberOfLines == 0 ? 0 : _numberOfLines;
    return gu_measure_wrapped(_font, _text, 0, cap);
}

- (CGRect)textRectForBounds:(CGRect)bounds limitedToNumberOfLines:(NSInteger)lines {
    NSInteger cap = lines == 0 ? 0 : lines;
    CGSize size = gu_measure_wrapped(_font, _text, bounds.size.width, cap);
    if (size.width > bounds.size.width) {
        size.width = bounds.size.width;
    }
    if (size.height > bounds.size.height) {
        size.height = bounds.size.height;
    }
    CGFloat x = bounds.origin.x;
    if (_textAlignment == NSTextAlignmentCenter) {
        x += (bounds.size.width - size.width) / 2;
    } else if (_textAlignment == NSTextAlignmentRight) {
        x += bounds.size.width - size.width;
    }
    CGFloat y = bounds.origin.y + (bounds.size.height - size.height) / 2;
    return CGRectMake(x, y, size.width, size.height);
}

- (void)drawTextInRect:(CGRect)rect {
    // The host mirror draws label text; guest drawRect:
    // overrides that call drawTextInRect: get the mirror's
    // rendering of the same text.
}

@end

// --- UIControl ------------------------------------------------

@implementation UIControl

- (id)initWithFrame:(CGRect)frame {
    self = [super initWithFrame:frame];
    if (!self) {
        return nil;
    }
    _enabled = YES;
    _selected = NO;
    _highlighted = NO;
    _contentHorizontalAlignment = UIControlContentHorizontalAlignmentCenter;
    _contentVerticalAlignment = UIControlContentVerticalAlignmentCenter;
    _targetActions = [NSMutableArray array];
    _tracking = NO;
    _touchInside = NO;
    return self;
}

- (BOOL)isEnabled {
    return _enabled;
}

- (void)setEnabled:(BOOL)enabled {
    _enabled = enabled;
    IOSGuestControlSetEnabled(self, enabled ? 1 : 0);
    [self setNeedsDisplay];
}

- (BOOL)isSelected {
    return _selected;
}

- (void)setSelected:(BOOL)selected {
    _selected = selected;
    IOSGuestControlSetState(self, selected ? 1 : 0, _highlighted ? 1 : 0);
    [self setNeedsDisplay];
}

- (BOOL)isHighlighted {
    return _highlighted;
}

- (void)setHighlighted:(BOOL)highlighted {
    _highlighted = highlighted;
    IOSGuestControlSetState(self, _selected ? 1 : 0, highlighted ? 1 : 0);
    [self setNeedsDisplay];
}

- (UIControlState)state {
    UIControlState state = UIControlStateNormal;
    if (_highlighted) {
        state |= UIControlStateHighlighted;
    }
    if (!_enabled) {
        state |= UIControlStateDisabled;
    }
    if (_selected) {
        state |= UIControlStateSelected;
    }
    return state;
}

- (BOOL)isTracking {
    return _tracking;
}

- (BOOL)isTouchInside {
    return _touchInside;
}

// Host touch state sync: the host touch pipeline owns
// tracking; it pushes the live values here before firing
// target-action so handlers read true state.
- (void)gu_syncControlState:(NSInteger)selected highlighted:(NSInteger)highlighted
                touchInside:(NSInteger)touchInside tracking:(NSInteger)tracking {
    _selected = selected != 0;
    _highlighted = highlighted != 0;
    _touchInside = touchInside != 0;
    _tracking = tracking != 0;
}

- (NSInteger)contentHorizontalAlignment {
    return _contentHorizontalAlignment;
}

- (void)setContentHorizontalAlignment:(NSInteger)alignment {
    _contentHorizontalAlignment = alignment;
    [self setNeedsLayout];
}

- (NSInteger)contentVerticalAlignment {
    return _contentVerticalAlignment;
}

- (void)setContentVerticalAlignment:(NSInteger)alignment {
    _contentVerticalAlignment = alignment;
    [self setNeedsLayout];
}

- (void)addTarget:(id)target action:(SEL)action forControlEvents:(UIControlEvents)events {
    if (!action || events == 0) {
        return;
    }
    NSString *actionName = [NSString stringWithUTF8String:(const char *)action];
    NSDictionary *entry = [NSDictionary dictionaryWithObjectsAndKeys:
        target ? target : (id)[NSNull null], @"target",
        actionName, @"action",
        [NSNumber numberWithUnsignedLong:(unsigned long)events], @"events",
        nil];
    [_targetActions addObject:entry];
    IOSGuestButtonAddTarget(self, target, (const char *)action, (NSInteger)events);
}

- (void)removeTarget:(id)target action:(SEL)action forControlEvents:(UIControlEvents)events {
    NSString *actionName = action
        ? [NSString stringWithUTF8String:(const char *)action]
        : nil;
    NSMutableArray *kept = [NSMutableArray array];
    for (NSUInteger i = 0; i < [_targetActions count]; i++) {
        NSDictionary *entry = [_targetActions objectAtIndex:i];
        id entryTarget = [entry objectForKey:@"target"];
        if (entryTarget == [NSNull null]) {
            entryTarget = nil;
        }
        NSString *entryAction = [entry objectForKey:@"action"];
        NSUInteger entryEvents =
            [[entry objectForKey:@"events"] unsignedLongValue];
        BOOL targetMatches = target == nil || entryTarget == target;
        BOOL actionMatches = actionName == nil ||
                             [entryAction isEqualToString:actionName];
        NSUInteger remaining = entryEvents & ~(NSUInteger)events;
        if (targetMatches && actionMatches) {
            if (remaining != 0) {
                NSDictionary *trimmed = [NSDictionary dictionaryWithObjectsAndKeys:
                    entryTarget ? entryTarget : (id)[NSNull null], @"target",
                    entryAction, @"action",
                    [NSNumber numberWithUnsignedLong:(unsigned long)remaining], @"events",
                    nil];
                [kept addObject:trimmed];
            }
        } else {
            [kept addObject:entry];
        }
    }
    _targetActions = kept;
    IOSGuestButtonRemoveTarget(self, target,
                               action ? (const char *)action : "",
                               (NSInteger)events);
}

- (NSArray *)allTargets {
    NSMutableArray *targets = [NSMutableArray array];
    for (NSUInteger i = 0; i < [_targetActions count]; i++) {
        id target = [[_targetActions objectAtIndex:i] objectForKey:@"target"];
        if (target && target != [NSNull null] &&
            ![targets containsObject:target]) {
            [targets addObject:target];
        }
    }
    return [NSArray arrayWithArray:targets];
}

- (UIControlEvents)allControlEvents {
    UIControlEvents events = 0;
    for (NSUInteger i = 0; i < [_targetActions count]; i++) {
        events |= (UIControlEvents)
            [[[_targetActions objectAtIndex:i] objectForKey:@"events"]
                unsignedLongValue];
    }
    return events;
}

- (NSArray *)actionsForTarget:(id)target forControlEvent:(UIControlEvents)event {
    NSMutableArray *actions = [NSMutableArray array];
    for (NSUInteger i = 0; i < [_targetActions count]; i++) {
        NSDictionary *entry = [_targetActions objectAtIndex:i];
        id entryTarget = [entry objectForKey:@"target"];
        if (entryTarget == [NSNull null]) {
            entryTarget = nil;
        }
        NSUInteger entryEvents =
            [[entry objectForKey:@"events"] unsignedLongValue];
        if (entryTarget == target && (entryEvents & (NSUInteger)event) != 0) {
            [actions addObject:[entry objectForKey:@"action"]];
        }
    }
    return [NSArray arrayWithArray:actions];
}

- (void)sendActionsForControlEvents:(UIControlEvents)events {
    // Programmatic sends are not gated by the enabled state;
    // only touch tracking is.
    NSArray *entries = [NSArray arrayWithArray:_targetActions];
    for (NSUInteger i = 0; i < [entries count]; i++) {
        NSDictionary *entry = [entries objectAtIndex:i];
        NSUInteger entryEvents =
            [[entry objectForKey:@"events"] unsignedLongValue];
        if ((entryEvents & (NSUInteger)events) == 0) {
            continue;
        }
        NSString *actionName = [entry objectForKey:@"action"];
        SEL action = (SEL)[actionName UTF8String];
        id target = [entry objectForKey:@"target"];
        if (target == [NSNull null]) {
            target = nil;
        }
        [self sendAction:action to:target forEvent:nil];
    }
}

- (void)sendAction:(SEL)action to:(id)target forEvent:(UIEvent *)event {
    id receiver = target;
    if (!receiver) {
        receiver = [self targetForAction:action withSender:self];
    }
    if (!receiver) {
        return;
    }
    [receiver performSelector:action withObject:self];
}

- (BOOL)beginTrackingWithTouch:(UITouch *)touch withEvent:(UIEvent *)event {
    return YES;
}

- (BOOL)continueTrackingWithTouch:(UITouch *)touch withEvent:(UIEvent *)event {
    return YES;
}

- (void)endTrackingWithTouch:(UITouch *)touch withEvent:(UIEvent *)event {
}

- (void)cancelTrackingWithEvent:(UIEvent *)event {
}

@end

// --- UIButton -------------------------------------------------

@implementation UIButton

+ (UIButton *)buttonWithType:(UIButtonType)type {
    UIButton *button = [[self alloc] initWithFrame:CGRectMake(0, 0, 0, 0)];
    if (button) {
        button->_buttonType = type;
    }
    return button;
}

- (id)initWithFrame:(CGRect)frame {
    self = [super initWithFrame:frame];
    if (!self) {
        return nil;
    }
    _buttonType = UIButtonTypeCustom;
    _titleNormal = nil;
    _titleHighlighted = nil;
    _titleSelected = nil;
    _titleDisabled = nil;
    _titleColorNormal = [UIColor systemBlueColor];
    _titleColorHighlighted = nil;
    _titleColorSelected = nil;
    _titleColorDisabled = nil;
    _titleShadowColorNormal = nil;
    _imageNormal = nil;
    _imageHighlighted = nil;
    _imageSelected = nil;
    _imageDisabled = nil;
    _backgroundImageNormal = nil;
    _titleLabel = nil;
    _imageView = nil;
    _contentEdgeInsets = UIEdgeInsetsMake(0, 0, 0, 0);
    _titleEdgeInsets = UIEdgeInsetsMake(0, 0, 0, 0);
    _imageEdgeInsets = UIEdgeInsetsMake(0, 0, 0, 0);
    _adjustsImageWhenHighlighted = YES;
    _adjustsImageWhenDisabled = YES;
    _showsTouchWhenHighlighted = NO;
    _reversesTitleShadowWhenHighlighted = NO;
    double r, g, b, a;
    if ([_titleColorNormal getRed:&r green:&g blue:&b alpha:&a]) {
        IOSGuestButtonSetTitleColor(self, r, g, b, a, 1, UIControlStateNormal);
    }
    return self;
}

- (UIButtonType)buttonType {
    return _buttonType;
}

- (NSString **)gu_titleSlot:(UIControlState)state {
    if (state & UIControlStateHighlighted) {
        return &_titleHighlighted;
    }
    if (state & UIControlStateDisabled) {
        return &_titleDisabled;
    }
    if (state & UIControlStateSelected) {
        return &_titleSelected;
    }
    return &_titleNormal;
}

- (UIColor **)gu_titleColorSlot:(UIControlState)state {
    if (state & UIControlStateHighlighted) {
        return &_titleColorHighlighted;
    }
    if (state & UIControlStateDisabled) {
        return &_titleColorDisabled;
    }
    if (state & UIControlStateSelected) {
        return &_titleColorSelected;
    }
    return &_titleColorNormal;
}

- (UIImage **)gu_imageSlot:(UIControlState)state {
    if (state & UIControlStateHighlighted) {
        return &_imageHighlighted;
    }
    if (state & UIControlStateDisabled) {
        return &_imageDisabled;
    }
    if (state & UIControlStateSelected) {
        return &_imageSelected;
    }
    return &_imageNormal;
}

- (void)setTitle:(NSString *)title forState:(UIControlState)state {
    *[self gu_titleSlot:state] = title;
    IOSGuestButtonSetTitle(self, title ? [title UTF8String] : "",
                           (NSInteger)state);
    if (state == UIControlStateNormal && _titleLabel) {
        [_titleLabel setText:title];
    }
    [self setNeedsDisplay];
    [self invalidateIntrinsicContentSize];
}

- (NSString *)titleForState:(UIControlState)state {
    NSString *title = *[self gu_titleSlot:state];
    if (!title && state != UIControlStateNormal) {
        title = _titleNormal;
    }
    return title;
}

- (void)setTitleColor:(UIColor *)color forState:(UIControlState)state {
    *[self gu_titleColorSlot:state] = color;
    double r = 0, g = 0, b = 0, a = 0;
    NSInteger has = 0;
    if (color && [color getRed:&r green:&g blue:&b alpha:&a]) {
        has = 1;
    }
    IOSGuestButtonSetTitleColor(self, r, g, b, a, has, (NSInteger)state);
    [self setNeedsDisplay];
}

- (UIColor *)titleColorForState:(UIControlState)state {
    UIColor *color = *[self gu_titleColorSlot:state];
    if (!color && state != UIControlStateNormal) {
        color = _titleColorNormal;
    }
    return color;
}

- (void)setTitleShadowColor:(UIColor *)color forState:(UIControlState)state {
    if (state == UIControlStateNormal) {
        _titleShadowColorNormal = color;
    }
    [self setNeedsDisplay];
}

- (UIColor *)titleShadowColorForState:(UIControlState)state {
    return _titleShadowColorNormal;
}

- (void)gu_bridgeImage:(UIImage *)image forState:(UIControlState)state {
    if (!image) {
        IOSGuestButtonSetImage(self, "", 17, 0, 2, 0, (NSInteger)state, 0);
        return;
    }
    IOSGuestButtonSetImage(self, [image->_name UTF8String],
                           image->_pointSize, image->_weight,
                           image->_symbolScale, image->_kind,
                           (NSInteger)state, image->_hostToken);
}

- (void)setImage:(UIImage *)image forState:(UIControlState)state {
    *[self gu_imageSlot:state] = image;
    [self gu_bridgeImage:image forState:state];
    if (state == UIControlStateNormal && _imageView) {
        [_imageView setImage:image];
    }
    [self setNeedsDisplay];
    [self invalidateIntrinsicContentSize];
}

- (UIImage *)imageForState:(UIControlState)state {
    UIImage *image = *[self gu_imageSlot:state];
    if (!image && state != UIControlStateNormal) {
        image = _imageNormal;
    }
    return image;
}

- (void)setBackgroundImage:(UIImage *)image forState:(UIControlState)state {
    if (state == UIControlStateNormal) {
        _backgroundImageNormal = image;
    }
    [self setNeedsDisplay];
}

- (UIImage *)backgroundImageForState:(UIControlState)state {
    return _backgroundImageNormal;
}

- (void)setAttributedTitle:(NSAttributedString *)title forState:(UIControlState)state {
    if (title && [title respondsToSelector:@selector(string)]) {
        [self setTitle:[(id)title string] forState:state];
    } else {
        [self setTitle:nil forState:state];
    }
}

- (NSAttributedString *)attributedTitleForState:(UIControlState)state {
    return nil;
}

- (UILabel *)titleLabel {
    if (!_titleLabel) {
        _titleLabel = [[UILabel alloc] initWithFrame:CGRectMake(0, 0, 0, 0)];
        [_titleLabel setText:_titleNormal];
        [_titleLabel setTextColor:_titleColorNormal];
        [_titleLabel setTextAlignment:NSTextAlignmentCenter];
    }
    return _titleLabel;
}

- (UIImageView *)imageView {
    if (!_imageView) {
        _imageView = [[UIImageView alloc] initWithImage:_imageNormal];
    }
    return _imageView;
}

- (NSString *)currentTitle {
    return [self titleForState:[self state]];
}

- (UIColor *)currentTitleColor {
    return [self titleColorForState:[self state]];
}

- (UIImage *)currentImage {
    return [self imageForState:[self state]];
}

- (UIEdgeInsets)contentEdgeInsets {
    return _contentEdgeInsets;
}

- (void)setContentEdgeInsets:(UIEdgeInsets)insets {
    _contentEdgeInsets = insets;
    [self setNeedsLayout];
    [self invalidateIntrinsicContentSize];
}

- (UIEdgeInsets)titleEdgeInsets {
    return _titleEdgeInsets;
}

- (void)setTitleEdgeInsets:(UIEdgeInsets)insets {
    _titleEdgeInsets = insets;
    [self setNeedsLayout];
}

- (UIEdgeInsets)imageEdgeInsets {
    return _imageEdgeInsets;
}

- (void)setImageEdgeInsets:(UIEdgeInsets)insets {
    _imageEdgeInsets = insets;
    [self setNeedsLayout];
}

- (BOOL)adjustsImageWhenHighlighted {
    return _adjustsImageWhenHighlighted;
}

- (void)setAdjustsImageWhenHighlighted:(BOOL)adjusts {
    _adjustsImageWhenHighlighted = adjusts;
}

- (BOOL)adjustsImageWhenDisabled {
    return _adjustsImageWhenDisabled;
}

- (void)setAdjustsImageWhenDisabled:(BOOL)adjusts {
    _adjustsImageWhenDisabled = adjusts;
}

- (BOOL)showsTouchWhenHighlighted {
    return _showsTouchWhenHighlighted;
}

- (void)setShowsTouchWhenHighlighted:(BOOL)shows {
    _showsTouchWhenHighlighted = shows;
}

- (BOOL)reversesTitleShadowWhenHighlighted {
    return _reversesTitleShadowWhenHighlighted;
}

- (void)setReversesTitleShadowWhenHighlighted:(BOOL)reverses {
    _reversesTitleShadowWhenHighlighted = reverses;
}

- (CGSize)intrinsicContentSize {
    UIFont *font = _titleLabel ? [_titleLabel font]
                               : [UIFont systemFontOfSize:17];
    NSString *title = [self currentTitle];
    CGFloat titleWidth = gu_measure_line(font, title);
    CGFloat titleHeight = title ? [font lineHeight] : 0;
    UIImage *image = [self currentImage];
    CGSize imageSize = image ? [image size] : CGSizeMake(0, 0);
    CGFloat width = titleWidth + imageSize.width;
    if (title && image) {
        width += 8;
    }
    width += 24 + _contentEdgeInsets.left + _contentEdgeInsets.right;
    CGFloat height = titleHeight > imageSize.height ? titleHeight
                                                     : imageSize.height;
    height += 12 + _contentEdgeInsets.top + _contentEdgeInsets.bottom;
    if (height < 30) {
        height = 30;
    }
    return CGSizeMake(gu_ceil(width), gu_ceil(height));
}

- (CGSize)sizeThatFits:(CGSize)size {
    return [self intrinsicContentSize];
}

- (void)press {
    [self sendActionsForControlEvents:UIControlEventTouchUpInside];
}

@end

// --- UIImageView ----------------------------------------------

@implementation UIImageView

- (id)initWithImage:(UIImage *)image {
    CGRect frame = CGRectMake(0, 0, 0, 0);
    if (image) {
        CGSize size = [image size];
        frame = CGRectMake(0, 0, size.width, size.height);
    }
    self = [self initWithFrame:frame];
    if (self) {
        [self setImage:image];
    }
    return self;
}

- (id)initWithImage:(UIImage *)image highlightedImage:(UIImage *)highlightedImage {
    self = [self initWithImage:image];
    if (self) {
        _highlightedImage = highlightedImage;
    }
    return self;
}

- (id)initWithFrame:(CGRect)frame {
    self = [super initWithFrame:frame];
    if (!self) {
        return nil;
    }
    _userInteractionEnabled = NO;
    _image = nil;
    _highlightedImage = nil;
    _highlighted = NO;
    _animationImages = nil;
    _animationDuration = 0;
    _animationRepeatCount = 0;
    _animating = NO;
    return self;
}

- (UIImage *)image {
    return _image;
}

- (void)setImage:(UIImage *)image {
    _image = image;
    if (!image) {
        IOSGuestImageViewSetImage(self, "", 17, 0, 2, 0, 0);
    } else {
        IOSGuestImageViewSetImage(self, [image->_name UTF8String],
                                  image->_pointSize, image->_weight,
                                  image->_symbolScale, image->_kind,
                                  image->_hostToken);
    }
    [self setNeedsDisplay];
    [self invalidateIntrinsicContentSize];
}

- (UIImage *)highlightedImage {
    return _highlightedImage;
}

- (void)setHighlightedImage:(UIImage *)image {
    _highlightedImage = image;
    [self setNeedsDisplay];
}

- (BOOL)isHighlighted {
    return _highlighted;
}

- (void)setHighlighted:(BOOL)highlighted {
    _highlighted = highlighted;
    [self setNeedsDisplay];
}

- (NSArray *)animationImages {
    if (!_animationImages) {
        return nil;
    }
    return [NSArray arrayWithArray:_animationImages];
}

- (void)setAnimationImages:(NSArray *)images {
    _animationImages = images ? [NSMutableArray arrayWithArray:images] : nil;
}

- (double)animationDuration {
    return _animationDuration;
}

- (void)setAnimationDuration:(double)duration {
    _animationDuration = duration;
}

- (NSInteger)animationRepeatCount {
    return _animationRepeatCount;
}

- (void)setAnimationRepeatCount:(NSInteger)count {
    _animationRepeatCount = count;
}

- (void)startAnimating {
    _animating = YES;
}

- (void)stopAnimating {
    _animating = NO;
}

- (BOOL)isAnimating {
    return _animating;
}

- (CGSize)intrinsicContentSize {
    UIImage *image = _highlighted && _highlightedImage
        ? _highlightedImage
        : _image;
    if (!image) {
        return CGSizeMake(-1, -1);
    }
    return [image size];
}

- (CGSize)sizeThatFits:(CGSize)size {
    CGSize intrinsic = [self intrinsicContentSize];
    if (intrinsic.width < 0) {
        return [super sizeThatFits:size];
    }
    return intrinsic;
}

@end

// --- UIColor --------------------------------------------------

@implementation UIColor

+ (UIColor *)colorWithRed:(CGFloat)red green:(CGFloat)green blue:(CGFloat)blue alpha:(CGFloat)alpha {
    return [[self alloc] initWithRed:red green:green blue:blue alpha:alpha];
}

+ (UIColor *)colorWithWhite:(CGFloat)white alpha:(CGFloat)alpha {
    return [[self alloc] initWithWhite:white alpha:alpha];
}

+ (UIColor *)colorWithHue:(CGFloat)hue saturation:(CGFloat)saturation brightness:(CGFloat)brightness alpha:(CGFloat)alpha {
    return [[self alloc] initWithHue:hue saturation:saturation
                           brightness:brightness alpha:alpha];
}

+ (UIColor *)colorWithDisplayP3Red:(CGFloat)red green:(CGFloat)green blue:(CGFloat)blue alpha:(CGFloat)alpha {
    return [self colorWithRed:red green:green blue:blue alpha:alpha];
}

+ (UIColor *)colorWithCGColor:(CGColorRef)cgColor {
    if (!cgColor) {
        return nil;
    }
    id object = (id)cgColor;
    if ([object isKindOfClass:[UIColor class]]) {
        return (UIColor *)object;
    }
    return nil;
}

+ (UIColor *)colorWithPatternImage:(UIImage *)image {
    UIColor *color = [[self alloc] init];
    if (color) {
        color->_patternImage = image;
        color->_a = 1;
    }
    return color;
}

+ (UIColor *)colorNamed:(NSString *)name {
    return nil;
}

+ (UIColor *)blackColor { return gu_color_rgb(0, 0, 0, 1); }
+ (UIColor *)whiteColor { return gu_color_rgb(1, 1, 1, 1); }
+ (UIColor *)clearColor { return gu_color_rgb(0, 0, 0, 0); }
+ (UIColor *)redColor { return gu_color_rgb(1, 0, 0, 1); }
+ (UIColor *)greenColor { return gu_color_rgb(0, 1, 0, 1); }
+ (UIColor *)blueColor { return gu_color_rgb(0, 0, 1, 1); }
+ (UIColor *)cyanColor { return gu_color_rgb(0, 1, 1, 1); }
+ (UIColor *)magentaColor { return gu_color_rgb(1, 0, 1, 1); }
+ (UIColor *)yellowColor { return gu_color_rgb(1, 1, 0, 1); }
+ (UIColor *)orangeColor { return gu_color_rgb(1, 0.5, 0, 1); }
+ (UIColor *)purpleColor { return gu_color_rgb(0.5, 0, 0.5, 1); }
+ (UIColor *)brownColor { return gu_color_rgb(0.6, 0.4, 0.2, 1); }
+ (UIColor *)grayColor { return gu_color_rgb(0.5, 0.5, 0.5, 1); }
+ (UIColor *)darkGrayColor { return gu_color_rgb(1.0 / 3, 1.0 / 3, 1.0 / 3, 1); }
+ (UIColor *)lightGrayColor { return gu_color_rgb(0.667, 0.667, 0.667, 1); }

+ (UIColor *)labelColor {
    return gu_color_dynamic(gu_color_rgb255(0, 0, 0, 1),
                            gu_color_rgb255(255, 255, 255, 1));
}
+ (UIColor *)secondaryLabelColor {
    return gu_color_dynamic(gu_color_rgb255(0, 0, 0, 0.6),
                            gu_color_rgb255(255, 255, 255, 0.6));
}
+ (UIColor *)tertiaryLabelColor {
    return gu_color_dynamic(gu_color_rgb255(0, 0, 0, 0.3),
                            gu_color_rgb255(255, 255, 255, 0.3));
}
+ (UIColor *)quaternaryLabelColor {
    return gu_color_dynamic(gu_color_rgb255(0, 0, 0, 0.18),
                            gu_color_rgb255(255, 255, 255, 0.18));
}
+ (UIColor *)placeholderTextColor {
    return gu_color_dynamic(gu_color_rgb255(60, 60, 67, 0.3),
                            gu_color_rgb255(235, 235, 245, 0.3));
}
+ (UIColor *)separatorColor {
    return gu_color_dynamic(gu_color_rgb255(60, 60, 67, 0.29),
                            gu_color_rgb255(84, 84, 88, 0.6));
}
+ (UIColor *)opaqueSeparatorColor {
    return gu_color_dynamic(gu_color_rgb255(198, 198, 200, 1),
                            gu_color_rgb255(56, 56, 58, 1));
}
+ (UIColor *)linkColor {
    return gu_color_dynamic(gu_color_rgb255(0, 122, 255, 1),
                            gu_color_rgb255(10, 132, 255, 1));
}
+ (UIColor *)systemBackgroundColor {
    return gu_color_dynamic(gu_color_rgb255(255, 255, 255, 1),
                            gu_color_rgb255(0, 0, 0, 1));
}
+ (UIColor *)secondarySystemBackgroundColor {
    return gu_color_dynamic(gu_color_rgb255(242, 242, 247, 1),
                            gu_color_rgb255(28, 28, 30, 1));
}
+ (UIColor *)tertiarySystemBackgroundColor {
    return gu_color_dynamic(gu_color_rgb255(255, 255, 255, 1),
                            gu_color_rgb255(44, 44, 46, 1));
}
+ (UIColor *)systemGroupedBackgroundColor {
    return gu_color_dynamic(gu_color_rgb255(242, 242, 247, 1),
                            gu_color_rgb255(0, 0, 0, 1));
}
+ (UIColor *)secondarySystemGroupedBackgroundColor {
    return gu_color_dynamic(gu_color_rgb255(255, 255, 255, 1),
                            gu_color_rgb255(28, 28, 30, 1));
}
+ (UIColor *)tertiarySystemGroupedBackgroundColor {
    return gu_color_dynamic(gu_color_rgb255(242, 242, 247, 1),
                            gu_color_rgb255(44, 44, 46, 1));
}
+ (UIColor *)systemBlueColor {
    return gu_color_dynamic(gu_color_rgb255(0, 122, 255, 1),
                            gu_color_rgb255(10, 132, 255, 1));
}
+ (UIColor *)systemGreenColor {
    return gu_color_dynamic(gu_color_rgb255(52, 199, 89, 1),
                            gu_color_rgb255(48, 209, 88, 1));
}
+ (UIColor *)systemIndigoColor {
    return gu_color_dynamic(gu_color_rgb255(88, 86, 214, 1),
                            gu_color_rgb255(94, 92, 230, 1));
}
+ (UIColor *)systemOrangeColor {
    return gu_color_dynamic(gu_color_rgb255(255, 149, 0, 1),
                            gu_color_rgb255(255, 159, 10, 1));
}
+ (UIColor *)systemPinkColor {
    return gu_color_dynamic(gu_color_rgb255(255, 45, 85, 1),
                            gu_color_rgb255(255, 55, 95, 1));
}
+ (UIColor *)systemPurpleColor {
    return gu_color_dynamic(gu_color_rgb255(175, 82, 222, 1),
                            gu_color_rgb255(191, 90, 242, 1));
}
+ (UIColor *)systemRedColor {
    return gu_color_dynamic(gu_color_rgb255(255, 59, 48, 1),
                            gu_color_rgb255(255, 69, 58, 1));
}
+ (UIColor *)systemTealColor {
    return gu_color_dynamic(gu_color_rgb255(90, 200, 250, 1),
                            gu_color_rgb255(100, 210, 255, 1));
}
+ (UIColor *)systemYellowColor {
    return gu_color_dynamic(gu_color_rgb255(255, 204, 0, 1),
                            gu_color_rgb255(255, 214, 10, 1));
}
+ (UIColor *)systemMintColor {
    return gu_color_dynamic(gu_color_rgb255(0, 199, 190, 1),
                            gu_color_rgb255(102, 212, 207, 1));
}
+ (UIColor *)systemCyanColor {
    return gu_color_dynamic(gu_color_rgb255(50, 173, 230, 1),
                            gu_color_rgb255(100, 210, 255, 1));
}
+ (UIColor *)systemGrayColor {
    return gu_color_dynamic(gu_color_rgb255(142, 142, 147, 1),
                            gu_color_rgb255(142, 142, 147, 1));
}
+ (UIColor *)systemGray2Color {
    return gu_color_dynamic(gu_color_rgb255(174, 174, 178, 1),
                            gu_color_rgb255(99, 99, 102, 1));
}
+ (UIColor *)systemGray3Color {
    return gu_color_dynamic(gu_color_rgb255(199, 199, 204, 1),
                            gu_color_rgb255(72, 72, 74, 1));
}
+ (UIColor *)systemGray4Color {
    return gu_color_dynamic(gu_color_rgb255(209, 209, 214, 1),
                            gu_color_rgb255(58, 58, 60, 1));
}
+ (UIColor *)systemGray5Color {
    return gu_color_dynamic(gu_color_rgb255(229, 229, 234, 1),
                            gu_color_rgb255(44, 44, 46, 1));
}
+ (UIColor *)systemGray6Color {
    return gu_color_dynamic(gu_color_rgb255(242, 242, 247, 1),
                            gu_color_rgb255(28, 28, 30, 1));
}
+ (UIColor *)systemFillColor {
    return gu_color_dynamic(gu_color_rgb255(120, 120, 128, 0.2),
                            gu_color_rgb255(120, 120, 128, 0.36));
}
+ (UIColor *)secondarySystemFillColor {
    return gu_color_dynamic(gu_color_rgb255(120, 120, 128, 0.16),
                            gu_color_rgb255(120, 120, 128, 0.32));
}
+ (UIColor *)tertiarySystemFillColor {
    return gu_color_dynamic(gu_color_rgb255(118, 118, 128, 0.12),
                            gu_color_rgb255(118, 118, 128, 0.24));
}
+ (UIColor *)quaternarySystemFillColor {
    return gu_color_dynamic(gu_color_rgb255(116, 116, 128, 0.08),
                            gu_color_rgb255(116, 116, 128, 0.18));
}
+ (UIColor *)lightTextColor {
    return gu_color_rgb255(255, 255, 255, 0.6);
}
+ (UIColor *)darkTextColor {
    return gu_color_rgb255(0, 0, 0, 0.6);
}

- (id)initWithRed:(CGFloat)red green:(CGFloat)green blue:(CGFloat)blue alpha:(CGFloat)alpha {
    self = [super init];
    if (!self) {
        return nil;
    }
    _r = gu_clamp01(red);
    _g = gu_clamp01(green);
    _b = gu_clamp01(blue);
    _a = gu_clamp01(alpha);
    _darkR = _r;
    _darkG = _g;
    _darkB = _b;
    _darkA = _a;
    _isDynamic = NO;
    _patternImage = nil;
    return self;
}

- (id)initWithWhite:(CGFloat)white alpha:(CGFloat)alpha {
    return [self initWithRed:white green:white blue:white alpha:alpha];
}

- (id)initWithHue:(CGFloat)hue saturation:(CGFloat)saturation brightness:(CGFloat)brightness alpha:(CGFloat)alpha {
    double h = hue - (double)(long long)hue;
    if (h < 0) {
        h += 1;
    }
    double s = gu_clamp01(saturation);
    double v = gu_clamp01(brightness);
    double scaled = h * 6.0;
    long long sector = (long long)scaled;
    double f = scaled - (double)sector;
    double p = v * (1 - s);
    double q = v * (1 - s * f);
    double t = v * (1 - s * (1 - f));
    double r, g, b;
    switch (sector % 6) {
        case 0: r = v; g = t; b = p; break;
        case 1: r = q; g = v; b = p; break;
        case 2: r = p; g = v; b = t; break;
        case 3: r = p; g = q; b = v; break;
        case 4: r = t; g = p; b = v; break;
        default: r = v; g = p; b = q; break;
    }
    return [self initWithRed:r green:g blue:b alpha:alpha];
}

- (BOOL)getRed:(CGFloat *)red green:(CGFloat *)green blue:(CGFloat *)blue alpha:(CGFloat *)alpha {
    if (_patternImage) {
        return NO;
    }
    if (red) *red = _r;
    if (green) *green = _g;
    if (blue) *blue = _b;
    if (alpha) *alpha = _a;
    return YES;
}

- (BOOL)getWhite:(CGFloat *)white alpha:(CGFloat *)alpha {
    if (_patternImage) {
        return NO;
    }
    if (white) {
        *white = (_r + _g + _b) / 3;
    }
    if (alpha) {
        *alpha = _a;
    }
    return YES;
}

- (BOOL)getHue:(CGFloat *)hue saturation:(CGFloat *)saturation brightness:(CGFloat *)brightness alpha:(CGFloat *)alpha {
    if (_patternImage) {
        return NO;
    }
    double max = _r > _g ? (_r > _b ? _r : _b) : (_g > _b ? _g : _b);
    double min = _r < _g ? (_r < _b ? _r : _b) : (_g < _b ? _g : _b);
    double delta = max - min;
    double h = 0;
    if (delta > 0) {
        if (max == _r) {
            h = ((_g - _b) / delta) / 6;
            if (h < 0) {
                h += 1;
            }
        } else if (max == _g) {
            h = ((_b - _r) / delta + 2) / 6;
        } else {
            h = ((_r - _g) / delta + 4) / 6;
        }
    }
    if (hue) *hue = h;
    if (saturation) *saturation = max > 0 ? delta / max : 0;
    if (brightness) *brightness = max;
    if (alpha) *alpha = _a;
    return YES;
}

- (CGColorRef)CGColor {
    // The guest color object stands in for its CGColor; host
    // CG calls that need components read them through the
    // bridge paths (setFill/setStroke below use RGB calls).
    return (CGColorRef)self;
}

- (UIColor *)colorWithAlphaComponent:(CGFloat)alpha {
    UIColor *result = [UIColor colorWithRed:_r green:_g blue:_b alpha:alpha];
    if (_isDynamic) {
        result->_darkR = _darkR;
        result->_darkG = _darkG;
        result->_darkB = _darkB;
        result->_darkA = gu_clamp01(alpha);
        result->_isDynamic = YES;
    }
    return result;
}

- (UIColor *)resolvedColorWithTraitCollection:(UITraitCollection *)traitCollection {
    return self;
}

- (void)setFill {
    CGContextRef context = UIGraphicsGetCurrentContext();
    if (context) {
        CGContextSetRGBFillColor(context, _r, _g, _b, _a);
    }
}

- (void)setStroke {
    CGContextRef context = UIGraphicsGetCurrentContext();
    if (context) {
        CGContextSetRGBStrokeColor(context, _r, _g, _b, _a);
    }
}

- (void)set {
    [self setFill];
    [self setStroke];
}

- (BOOL)isEqual:(id)other {
    if (other == self) {
        return YES;
    }
    if (!other || ![other isKindOfClass:[UIColor class]]) {
        return NO;
    }
    UIColor *color = (UIColor *)other;
    double epsilon = 0.0001;
    return gu_abs(_r - color->_r) < epsilon &&
           gu_abs(_g - color->_g) < epsilon &&
           gu_abs(_b - color->_b) < epsilon &&
           gu_abs(_a - color->_a) < epsilon &&
           _isDynamic == color->_isDynamic;
}

- (id)copy {
    return self;
}

- (id)copyWithZone:(void *)zone {
    return self;
}

- (NSString *)description {
    return [NSString stringWithFormat:
        @"UIExtendedSRGBColorSpace %.4g %.4g %.4g %.4g", _r, _g, _b, _a];
}

@end

// --- UIFont ---------------------------------------------------

static NSString *gu_font_name_for(double weight, BOOL italic, BOOL mono,
                                  BOOL monoDigits) {
    if (mono) {
        return italic ? @".SFUI-MonoItalic" : @".SFUI-Mono";
    }
    if (monoDigits) {
        return @".SFUI-Regular";
    }
    if (weight >= 0.62) {
        return italic ? @".SFUI-BlackItalic" : @".SFUI-Black";
    }
    if (weight >= 0.4) {
        return italic ? @".SFUI-BoldItalic" : @".SFUI-Bold";
    }
    if (weight >= 0.3) {
        return italic ? @".SFUI-SemiboldItalic" : @".SFUI-Semibold";
    }
    if (weight >= 0.23) {
        return italic ? @".SFUI-MediumItalic" : @".SFUI-Medium";
    }
    if (weight <= -0.8) {
        return italic ? @".SFUI-UltraLightItalic" : @".SFUI-UltraLight";
    }
    if (weight <= -0.6) {
        return italic ? @".SFUI-ThinItalic" : @".SFUI-Thin";
    }
    if (weight <= -0.4) {
        return italic ? @".SFUI-LightItalic" : @".SFUI-Light";
    }
    return italic ? @".SFUI-RegularItalic" : @".SFUI-Regular";
}

static UIFont *gu_font_make(double size, double weight, BOOL italic, BOOL mono,
                            BOOL monoDigits, NSString *name) {
    UIFont *font = [[UIFont alloc] init];
    if (!font) {
        return nil;
    }
    font->_size = size > 0 ? size : 17;
    font->_weight = weight;
    font->_italic = italic;
    font->_mono = mono;
    font->_monoDigits = monoDigits;
    font->_name = name ? name : gu_font_name_for(weight, italic, mono, monoDigits);
    font->_familyName = @".SFUI";
    return font;
}

static BOOL gu_name_contains(NSString *name, const char *needle) {
    const char *utf8 = [name UTF8String];
    NSUInteger needleLength = 0;
    while (needle[needleLength]) {
        needleLength++;
    }
    NSUInteger length = 0;
    while (utf8[length]) {
        length++;
    }
    if (needleLength > length) {
        return NO;
    }
    for (NSUInteger start = 0; start + needleLength <= length; start++) {
        BOOL match = YES;
        for (NSUInteger i = 0; i < needleLength; i++) {
            char a = utf8[start + i];
            char b = needle[i];
            if (a >= 'A' && a <= 'Z') a = (char)(a - 'A' + 'a');
            if (b >= 'A' && b <= 'Z') b = (char)(b - 'A' + 'a');
            if (a != b) {
                match = NO;
                break;
            }
        }
        if (match) {
            return YES;
        }
    }
    return NO;
}

@implementation UIFont

+ (UIFont *)systemFontOfSize:(CGFloat)size {
    return gu_font_make(size, 0, NO, NO, NO, nil);
}

+ (UIFont *)systemFontOfSize:(CGFloat)size weight:(UIFontWeight)weight {
    return gu_font_make(size, weight, NO, NO, NO, nil);
}

+ (UIFont *)boldSystemFontOfSize:(CGFloat)size {
    return gu_font_make(size, UIFontWeightBold, NO, NO, NO, nil);
}

+ (UIFont *)italicSystemFontOfSize:(CGFloat)size {
    return gu_font_make(size, 0, YES, NO, NO, nil);
}

+ (UIFont *)monospacedSystemFontOfSize:(CGFloat)size weight:(UIFontWeight)weight {
    return gu_font_make(size, weight, NO, YES, NO, nil);
}

+ (UIFont *)monospacedDigitSystemFontOfSize:(CGFloat)size weight:(UIFontWeight)weight {
    return gu_font_make(size, weight, NO, NO, YES, nil);
}

+ (UIFont *)fontWithName:(NSString *)name size:(CGFloat)size {
    if (!name) {
        return nil;
    }
    static const char *known[] = {
        ".sfui", ".sfnstext", ".sfnsdisplay", "sfpro", "sfcompact",
        "sfsymbol", "helvetica", "arial", "timesnewroman", "times",
        "georgia", "verdana", "courier", "menlo", "consolas",
        "futura", "avenir", "noto", "roboto", "system", "sansserif",
        "serif", "monospace",
    };
    BOOL found = NO;
    for (NSUInteger i = 0; i < sizeof(known) / sizeof(known[0]); i++) {
        if (gu_name_contains(name, known[i])) {
            found = YES;
            break;
        }
    }
    if (!found) {
        return nil;
    }
    BOOL italic = gu_name_contains(name, "italic") ||
                  gu_name_contains(name, "oblique");
    double weight = 0;
    if (gu_name_contains(name, "black") || gu_name_contains(name, "heavy")) {
        weight = 0.62;
    } else if (gu_name_contains(name, "bold")) {
        weight = 0.4;
    } else if (gu_name_contains(name, "semibold") ||
               gu_name_contains(name, "demibold")) {
        weight = 0.3;
    } else if (gu_name_contains(name, "medium")) {
        weight = 0.23;
    } else if (gu_name_contains(name, "light")) {
        weight = -0.4;
    } else if (gu_name_contains(name, "thin")) {
        weight = -0.6;
    } else if (gu_name_contains(name, "ultralight")) {
        weight = -0.8;
    }
    BOOL mono = gu_name_contains(name, "mono") ||
                gu_name_contains(name, "courier") ||
                gu_name_contains(name, "menlo") ||
                gu_name_contains(name, "consolas");
    return gu_font_make(size, weight, italic, mono, NO, name);
}

+ (UIFont *)fontWithDescriptor:(UIFontDescriptor *)descriptor size:(CGFloat)size {
    if (!descriptor) {
        return [self systemFontOfSize:size];
    }
    CGFloat resolved = size > 0 ? size : [descriptor pointSize];
    return gu_font_make(resolved, descriptor->_weight, descriptor->_italic,
                        descriptor->_mono, NO, [descriptor postscriptName]);
}

+ (UIFont *)preferredFontForTextStyle:(NSString *)style {
    return [self preferredFontForTextStyle:style
             compatibleWithTraitCollection:nil];
}

+ (UIFont *)preferredFontForTextStyle:(NSString *)style
        compatibleWithTraitCollection:(UITraitCollection *)traitCollection {
    NSString *normalized = style ? [style lowercaseString] : @"";
    if ([normalized hasPrefix:@"uictfonttextstyle"]) {
        normalized = [normalized substringFromIndex:17];
    }
    double size = 17;
    double weight = 0;
    if ([normalized isEqualToString:@"largetitle"]) {
        size = 34;
    } else if ([normalized isEqualToString:@"title1"]) {
        size = 28;
    } else if ([normalized isEqualToString:@"title2"]) {
        size = 22;
    } else if ([normalized isEqualToString:@"title3"]) {
        size = 20;
    } else if ([normalized isEqualToString:@"headline"]) {
        size = 17;
        weight = 0.3;
    } else if ([normalized isEqualToString:@"subheadline"]) {
        size = 15;
    } else if ([normalized isEqualToString:@"body"]) {
        size = 17;
    } else if ([normalized isEqualToString:@"callout"]) {
        size = 16;
    } else if ([normalized isEqualToString:@"footnote"]) {
        size = 13;
    } else if ([normalized isEqualToString:@"caption1"]) {
        size = 12;
    } else if ([normalized isEqualToString:@"caption2"]) {
        size = 11;
    }
    return gu_font_make(size, weight, NO, NO, NO, nil);
}

+ (CGFloat)systemFontSize {
    return 14;
}

+ (CGFloat)smallSystemFontSize {
    return 12;
}

+ (CGFloat)labelFontSize {
    return 17;
}

+ (CGFloat)buttonFontSize {
    return 18;
}

+ (NSArray *)familyNames {
    return [NSArray arrayWithObjects:@".SFUI", @"Helvetica", @"Arial",
            @"Courier", @"Menlo", @"Georgia", @"Times New Roman", nil];
}

+ (NSArray *)fontNamesForFamilyName:(NSString *)familyName {
    if ([familyName isEqualToString:@".SFUI"]) {
        return [NSArray arrayWithObjects:@".SFUI-Regular", @".SFUI-Bold",
                @".SFUI-RegularItalic", @".SFUI-BoldItalic", nil];
    }
    if (!familyName) {
        return [NSArray array];
    }
    return [NSArray arrayWithObject:familyName];
}

- (CGFloat)pointSize {
    return _size;
}

- (NSString *)fontName {
    return _name;
}

- (NSString *)familyName {
    return _familyName;
}

- (CGFloat)ascender {
    return (CGFloat)GUEST_FONT_ASCENDER * gu_font_scale(self);
}

- (CGFloat)descender {
    return (CGFloat)GUEST_FONT_DESCENDER * gu_font_scale(self);
}

- (CGFloat)capHeight {
    return (CGFloat)GUEST_FONT_CAP_HEIGHT * gu_font_scale(self);
}

- (CGFloat)xHeight {
    return (CGFloat)GUEST_FONT_X_HEIGHT * gu_font_scale(self);
}

- (CGFloat)lineHeight {
    double units = (double)GUEST_FONT_ASCENDER -
                   (double)GUEST_FONT_DESCENDER +
                   (double)GUEST_FONT_LINE_GAP;
    return (CGFloat)(units * gu_font_scale(self));
}

- (CGFloat)leading {
    return (CGFloat)GUEST_FONT_LINE_GAP * gu_font_scale(self);
}

- (UIFont *)fontWithSize:(CGFloat)size {
    return gu_font_make(size, _weight, _italic, _mono, _monoDigits, _name);
}

- (UIFontDescriptor *)fontDescriptor {
    UIFontDescriptor *descriptor = [[UIFontDescriptor alloc] init];
    if (!descriptor) {
        return nil;
    }
    descriptor->_name = _name;
    descriptor->_size = _size;
    descriptor->_weight = _weight;
    descriptor->_italic = _italic;
    descriptor->_mono = _mono;
    return descriptor;
}

- (BOOL)isEqual:(id)other {
    if (other == self) {
        return YES;
    }
    if (!other || ![other isKindOfClass:[UIFont class]]) {
        return NO;
    }
    UIFont *font = (UIFont *)other;
    return _size == font->_size && _weight == font->_weight &&
           _italic == font->_italic && _mono == font->_mono &&
           [_name isEqualToString:font->_name];
}

- (NSString *)description {
    return [NSString stringWithFormat:@"<%@: %p> font-family: \"%@\"; "
            "font-weight: normal; font-style: normal; font-size: %.2fpt",
            @"UIFont", self, _familyName, _size];
}

@end

@implementation UIFontDescriptor

+ (UIFontDescriptor *)fontDescriptorWithName:(NSString *)name size:(CGFloat)size {
    UIFontDescriptor *descriptor = [[self alloc] init];
    if (!descriptor) {
        return nil;
    }
    descriptor->_name = name;
    descriptor->_size = size;
    descriptor->_weight = 0;
    descriptor->_italic = NO;
    descriptor->_mono = NO;
    return descriptor;
}

+ (UIFontDescriptor *)fontDescriptorWithFontAttributes:(NSDictionary *)attributes {
    NSString *name = [attributes objectForKey:@"NSFontNameAttribute"];
    NSNumber *size = [attributes objectForKey:@"NSFontSizeAttribute"];
    UIFontDescriptor *descriptor = [self fontDescriptorWithName:name
        size:size ? [size doubleValue] : 0];
    return descriptor;
}

- (UIFontDescriptor *)fontDescriptorWithSize:(CGFloat)size {
    UIFontDescriptor *descriptor = [[UIFontDescriptor alloc] init];
    if (!descriptor) {
        return nil;
    }
    descriptor->_name = _name;
    descriptor->_size = size;
    descriptor->_weight = _weight;
    descriptor->_italic = _italic;
    descriptor->_mono = _mono;
    return descriptor;
}

- (UIFontDescriptor *)fontDescriptorWithSymbolicTraits:(NSUInteger)traits {
    UIFontDescriptor *descriptor = [self fontDescriptorWithSize:_size];
    if (!descriptor) {
        return nil;
    }
    descriptor->_italic = (traits & 1) != 0;
    if (traits & 2) {
        descriptor->_weight = UIFontWeightBold;
    }
    descriptor->_mono = (traits & 1024) != 0;
    return descriptor;
}

- (UIFontDescriptor *)fontDescriptorWithFace:(NSString *)face {
    UIFontDescriptor *descriptor = [self fontDescriptorWithSize:_size];
    if (descriptor && face) {
        descriptor->_name = face;
    }
    return descriptor;
}

- (NSString *)postscriptName {
    return _name ? _name : gu_font_name_for(_weight, _italic, _mono, NO);
}

- (CGFloat)pointSize {
    return _size;
}

- (NSUInteger)symbolicTraits {
    NSUInteger traits = 0;
    if (_italic) {
        traits |= 1;
    }
    if (_weight >= UIFontWeightBold) {
        traits |= 2;
    }
    if (_mono) {
        traits |= 1024;
    }
    return traits;
}

- (NSDictionary *)fontAttributes {
    NSMutableDictionary *attributes = [NSMutableDictionary dictionary];
    if (_name) {
        [attributes setObject:_name forKey:@"NSFontNameAttribute"];
    }
    [attributes setObject:[NSNumber numberWithDouble:_size]
                   forKey:@"NSFontSizeAttribute"];
    return [attributes copy];
}

@end

// --- UIImage --------------------------------------------------

@implementation UIImageConfiguration
@end

@implementation UIImageSymbolConfiguration

+ (UIImageSymbolConfiguration *)configurationWithPointSize:(CGFloat)pointSize {
    return [self configurationWithPointSize:pointSize weight:0 scale:2];
}

+ (UIImageSymbolConfiguration *)configurationWithPointSize:(CGFloat)pointSize
                                                    weight:(UIFontWeight)weight {
    return [self configurationWithPointSize:pointSize weight:weight scale:2];
}

+ (UIImageSymbolConfiguration *)configurationWithPointSize:(CGFloat)pointSize
                                                    weight:(UIFontWeight)weight
                                                     scale:(UIImageSymbolScale)scale {
    UIImageSymbolConfiguration *configuration = [[self alloc] init];
    if (!configuration) {
        return nil;
    }
    configuration->_pointSize = pointSize;
    configuration->_weight = weight;
    configuration->_scale = scale;
    configuration->_textStyle = nil;
    return configuration;
}

+ (UIImageSymbolConfiguration *)configurationWithScale:(UIImageSymbolScale)scale {
    return [self configurationWithPointSize:17 weight:0 scale:scale];
}

+ (UIImageSymbolConfiguration *)configurationWithTextStyle:(NSString *)style {
    return [self configurationWithTextStyle:style scale:2];
}

+ (UIImageSymbolConfiguration *)configurationWithTextStyle:(NSString *)style
                                                     scale:(UIImageSymbolScale)scale {
    UIFont *font = [UIFont preferredFontForTextStyle:style];
    UIImageSymbolConfiguration *configuration =
        [self configurationWithPointSize:[font pointSize] weight:0 scale:scale];
    if (configuration) {
        configuration->_textStyle = style;
    }
    return configuration;
}

+ (UIImageSymbolConfiguration *)configurationWithFont:(UIFont *)font {
    return [self configurationWithFont:font scale:2];
}

+ (UIImageSymbolConfiguration *)configurationWithFont:(UIFont *)font
                                                scale:(UIImageSymbolScale)scale {
    return [self configurationWithPointSize:font ? [font pointSize] : 17
                                     weight:font ? font->_weight : 0
                                      scale:scale];
}

- (UIImageSymbolConfiguration *)configurationWithPointSize:(CGFloat)pointSize {
    return [UIImageSymbolConfiguration configurationWithPointSize:pointSize
        weight:_weight scale:_scale];
}

- (UIImageSymbolConfiguration *)configurationWithScale:(UIImageSymbolScale)scale {
    return [UIImageSymbolConfiguration configurationWithPointSize:_pointSize
        weight:_weight scale:scale];
}

- (CGFloat)pointSize {
    return _pointSize;
}

- (UIFontWeight)weight {
    return _weight;
}

- (UIImageSymbolScale)scale {
    return _scale;
}

@end

static UIImage *gu_symbol_image(NSString *name,
                                UIImageSymbolConfiguration *configuration) {
    if (!name || !gu_symbol_known(name)) {
        return nil;
    }
    double pointSize = 17;
    double weight = 0;
    NSInteger scale = 2;
    if (configuration) {
        if (configuration->_pointSize > 0) {
            pointSize = configuration->_pointSize;
        }
        weight = configuration->_weight;
        scale = configuration->_scale;
    }
    double effective = pointSize * gu_symbol_scale_factor(scale);
    CGSize aspect = gu_symbol_aspect(name);
    UIImage *image = [[UIImage alloc] init];
    if (!image) {
        return nil;
    }
    image->_kind = 1;
    image->_name = name;
    image->_pointSize = pointSize;
    image->_weight = weight;
    image->_symbolScale = scale;
    image->_width = effective * aspect.width;
    image->_height = effective * aspect.height;
    image->_scale = 3.0;
    image->_renderingMode = UIImageRenderingModeAlwaysTemplate;
    image->_tintColor = nil;
    image->_capInsets = UIEdgeInsetsMake(0, 0, 0, 0);
    image->_resizingMode = UIImageResizingModeStretch;
    image->_hostToken = 0;
    return image;
}

static UIImage *gu_image_copy(UIImage *source) {
    UIImage *image = [[UIImage alloc] init];
    if (!image) {
        return nil;
    }
    image->_kind = source->_kind;
    image->_name = source->_name;
    image->_pointSize = source->_pointSize;
    image->_weight = source->_weight;
    image->_symbolScale = source->_symbolScale;
    image->_width = source->_width;
    image->_height = source->_height;
    image->_scale = source->_scale;
    image->_renderingMode = source->_renderingMode;
    image->_tintColor = source->_tintColor;
    image->_capInsets = source->_capInsets;
    image->_resizingMode = source->_resizingMode;
    image->_hostToken = source->_hostToken;
    return image;
}

@implementation UIImage

+ (UIImage *)systemImageNamed:(NSString *)name {
    return gu_symbol_image(name, nil);
}

+ (UIImage *)systemImageNamed:(NSString *)name
            withConfiguration:(UIImageSymbolConfiguration *)configuration {
    return gu_symbol_image(name, configuration);
}

+ (UIImage *)systemImageNamed:(NSString *)name
    compatibleWithTraitCollection:(UITraitCollection *)traitCollection {
    return gu_symbol_image(name, nil);
}

+ (UIImage *)imageNamed:(NSString *)name {
    return [self imageNamed:name inBundle:nil
        compatibleWithTraitCollection:nil];
}

+ (UIImage *)imageNamed:(NSString *)name inBundle:(NSBundle *)bundle
    compatibleWithTraitCollection:(UITraitCollection *)traitCollection {
    if (!name) {
        return nil;
    }
    double width = 0;
    double height = 0;
    if (!IOSGuestNamedImageSize([name UTF8String], &width, &height)) {
        return nil;
    }
    UIImage *image = [[self alloc] init];
    if (!image) {
        return nil;
    }
    image->_kind = 2;
    image->_name = name;
    image->_pointSize = 17;
    image->_weight = 0;
    image->_symbolScale = 2;
    image->_width = width;
    image->_height = height;
    image->_scale = 1.0;
    image->_renderingMode = UIImageRenderingModeAutomatic;
    image->_tintColor = nil;
    image->_capInsets = UIEdgeInsetsMake(0, 0, 0, 0);
    image->_resizingMode = UIImageResizingModeStretch;
    image->_hostToken = 0;
    return image;
}

+ (UIImage *)imageWithData:(NSData *)data {
    return [self imageWithData:data scale:1.0];
}

+ (UIImage *)imageWithData:(NSData *)data scale:(CGFloat)scale {
    if (!data) {
        return nil;
    }
    double width = 0;
    double height = 0;
    unsigned long token = IOSGuestImageFromNSData(data, scale, &width, &height);
    if (token == 0) {
        return nil;
    }
    UIImage *image = [[self alloc] init];
    if (!image) {
        return nil;
    }
    image->_kind = 3;
    image->_name = nil;
    image->_pointSize = 17;
    image->_weight = 0;
    image->_symbolScale = 2;
    image->_width = width;
    image->_height = height;
    image->_scale = scale > 0 ? scale : 1.0;
    image->_renderingMode = UIImageRenderingModeAutomatic;
    image->_tintColor = nil;
    image->_capInsets = UIEdgeInsetsMake(0, 0, 0, 0);
    image->_resizingMode = UIImageResizingModeStretch;
    image->_hostToken = token;
    return image;
}

+ (UIImage *)imageWithContentsOfFile:(NSString *)path {
    return nil;
}

- (CGSize)size {
    return CGSizeMake(_width, _height);
}

- (CGFloat)scale {
    return _scale;
}

- (UIImageRenderingMode)renderingMode {
    return _renderingMode;
}

- (UIImage *)imageWithRenderingMode:(UIImageRenderingMode)mode {
    UIImage *image = gu_image_copy(self);
    if (image) {
        image->_renderingMode = mode;
    }
    return image;
}

- (UIImage *)withTintColor:(UIColor *)color {
    return [self withTintColor:color
                 renderingMode:UIImageRenderingModeAlwaysTemplate];
}

- (UIImage *)withTintColor:(UIColor *)color renderingMode:(UIImageRenderingMode)mode {
    UIImage *image = gu_image_copy(self);
    if (image) {
        image->_tintColor = color;
        image->_renderingMode = mode;
    }
    return image;
}

- (UIImage *)resizableImageWithCapInsets:(UIEdgeInsets)insets {
    return [self resizableImageWithCapInsets:insets
                                resizingMode:UIImageResizingModeStretch];
}

- (UIImage *)resizableImageWithCapInsets:(UIEdgeInsets)insets
                            resizingMode:(UIImageResizingMode)mode {
    UIImage *image = gu_image_copy(self);
    if (image) {
        image->_capInsets = insets;
        image->_resizingMode = mode;
    }
    return image;
}

- (UIEdgeInsets)capInsets {
    return _capInsets;
}

- (UIImageResizingMode)resizingMode {
    return _resizingMode;
}

- (UIImageSymbolConfiguration *)symbolConfiguration {
    if (_kind != 1) {
        return nil;
    }
    return [UIImageSymbolConfiguration configurationWithPointSize:_pointSize
        weight:_weight scale:_symbolScale];
}

- (UIImage *)applySymbolConfiguration:(UIImageSymbolConfiguration *)configuration {
    if (_kind != 1 || !configuration) {
        return self;
    }
    return gu_symbol_image(_name, configuration);
}

- (BOOL)isSymbolImage {
    return _kind == 1;
}

- (id)CGImage {
    // The guest CGImage is the image object itself (the
    // same convention as UIColor's CGColor): CALayer
    // contents accepts it and bridges the image parts.
    return self;
}

- (NSInteger)imageOrientation {
    return 0;
}

- (NSArray *)images {
    return nil;
}

- (double)duration {
    return 0;
}

- (UIEdgeInsets)alignmentRectInsets {
    return UIEdgeInsetsMake(0, 0, 0, 0);
}

- (UIImage *)imageWithAlignmentRectInsets:(UIEdgeInsets)insets {
    return gu_image_copy(self);
}

- (NSString *)description {
    return [NSString stringWithFormat:@"<UIImage: %p> size {%.1f, %.1f} "
            "scale %.1f", self, _width, _height, _scale];
}

@end

// --- UIScreen -------------------------------------------------

@implementation UIScreen

+ (UIScreen *)mainScreen {
    static UIScreen *screen = nil;
    if (!screen) {
        screen = [[UIScreen alloc] init];
        screen->_brightness = 1.0;
        screen->_captured = NO;
        screen->_wantsDimming = NO;
        screen->_overscan = 0;
        screen->_maximumFramesPerSecond = 60;
    }
    return screen;
}

- (CGRect)bounds {
    return CGRectMake(0, 0, 390, 844);
}

- (CGRect)applicationFrame {
    return CGRectMake(0, 47, 390, 844 - 47);
}

- (CGFloat)scale {
    return 3.0;
}

- (CGFloat)nativeScale {
    return 3.0;
}

- (CGRect)nativeBounds {
    return CGRectMake(0, 0, 390 * 3, 844 * 3);
}

- (CGFloat)brightness {
    return _brightness;
}

- (void)setBrightness:(CGFloat)brightness {
    _brightness = gu_clamp01(brightness);
}

- (BOOL)isCaptured {
    return _captured;
}

- (BOOL)wantsSoftwareDimming {
    return _wantsDimming;
}

- (void)setWantsSoftwareDimming:(BOOL)wants {
    _wantsDimming = wants;
}

- (NSInteger)overscanCompensation {
    return _overscan;
}

- (void)setOverscanCompensation:(NSInteger)compensation {
    _overscan = compensation;
}

- (NSInteger)maximumFramesPerSecond {
    return _maximumFramesPerSecond;
}

- (UITraitCollection *)traitCollection {
    return nil;
}

- (id)coordinateSpace {
    return nil;
}

- (id)fixedCoordinateSpace {
    return nil;
}

- (UIScreen *)mirroredScreen {
    return nil;
}

- (id)currentMode {
    return nil;
}

- (NSArray *)availableModes {
    return [NSArray array];
}

- (id)preferredMode {
    return nil;
}

- (UIView *)snapshotViewAfterScreenUpdates:(BOOL)afterUpdates {
    return nil;
}

- (UIView *)focusedView {
    return nil;
}

@end

// --- UIDevice -------------------------------------------------

@implementation UIDevice

+ (UIDevice *)currentDevice {
    static UIDevice *device = nil;
    if (!device) {
        device = [[UIDevice alloc] init];
        device->_batteryMonitoring = NO;
        device->_proximityMonitoring = NO;
        device->_orientationNotifications = NO;
        device->_vendorIdentifier = nil;
    }
    return device;
}

- (NSString *)name {
    return @"iPhone";
}

- (NSString *)model {
    return @"iPhone";
}

- (NSString *)localizedModel {
    return @"iPhone";
}

- (NSString *)systemName {
    return @"iOS";
}

- (NSString *)systemVersion {
    return @"17.0";
}

- (UIUserInterfaceIdiom)userInterfaceIdiom {
    return UIUserInterfaceIdiomPhone;
}

- (NSUUID *)identifierForVendor {
    if (!_vendorIdentifier) {
        _vendorIdentifier = [[NSUUID alloc]
            initWithUUIDString:@"00000000-0000-0000-0000-000000000001"];
    }
    return _vendorIdentifier;
}

- (BOOL)isMultitaskingSupported {
    return YES;
}

- (BOOL)isBatteryMonitoringEnabled {
    return _batteryMonitoring;
}

- (void)setBatteryMonitoringEnabled:(BOOL)enabled {
    _batteryMonitoring = enabled;
}

- (float)batteryLevel {
    return 0.85f;
}

- (UIDeviceBatteryState)batteryState {
    return UIDeviceBatteryStateCharging;
}

- (BOOL)isProximityMonitoringEnabled {
    return _proximityMonitoring;
}

- (void)setProximityMonitoringEnabled:(BOOL)enabled {
    _proximityMonitoring = enabled;
}

- (BOOL)proximityState {
    return NO;
}

- (UIDeviceOrientation)orientation {
    return UIDeviceOrientationPortrait;
}

- (BOOL)generatesDeviceOrientationNotifications {
    return _orientationNotifications;
}

- (void)beginGeneratingDeviceOrientationNotifications {
    _orientationNotifications = YES;
}

- (void)endGeneratingDeviceOrientationNotifications {
    _orientationNotifications = NO;
}

- (void)playInputClick {
}

@end

// --- UIWindow -------------------------------------------------

@implementation UIWindow

- (id)initWithFrame:(CGRect)frame {
    self = [super initWithFrame:frame];
    if (!self) {
        return nil;
    }
    _rootViewController = nil;
    _windowLevel = UIWindowLevelNormal;
    _isKeyWindow = NO;
    _screen = [UIScreen mainScreen];
    return self;
}

- (id)initWithWindowScene:(UIWindowScene *)scene {
    return [self initWithFrame:[[UIScreen mainScreen] bounds]];
}

- (UIViewController *)rootViewController {
    return _rootViewController;
}

- (void)setRootViewController:(UIViewController *)viewController {
    UIViewController *old = _rootViewController;
    if (old && [old viewIfLoaded]) {
        [[old viewIfLoaded] removeFromSuperview];
    }
    _rootViewController = viewController;
    IOSGuestWindowSetRoot(self, viewController);
    if (viewController) {
        UIView *rootView = [viewController view];
        if (rootView) {
            [rootView setFrame:[self bounds]];
            [self addSubview:rootView];
        }
    }
}

- (void)makeKeyAndVisible {
    _isKeyWindow = YES;
    _hidden = NO;
    IOSGuestViewSetHidden(self, 0);
    IOSGuestWindowMakeKeyAndVisible(self);
}

- (void)makeKeyWindow {
    _isKeyWindow = YES;
    IOSGuestWindowMakeKey(self);
}

- (BOOL)isKeyWindow {
    return _isKeyWindow;
}

- (void)becomeKeyWindow {
    _isKeyWindow = YES;
}

- (void)resignKeyWindow {
    _isKeyWindow = NO;
}

- (UIWindowLevel)windowLevel {
    return _windowLevel;
}

- (void)setWindowLevel:(UIWindowLevel)level {
    _windowLevel = level;
}

- (UIScreen *)screen {
    return _screen ? _screen : [UIScreen mainScreen];
}

- (UIWindowScene *)windowScene {
    return nil;
}

- (void)sendEvent:(UIEvent *)event {
}

- (UIResponder *)nextResponder {
    return nil;
}

@end

// --- Bar items ------------------------------------------------

@implementation UIBarItem

- (NSString *)title {
    return _title;
}

- (void)setTitle:(NSString *)title {
    _title = title;
}

- (UIImage *)image {
    return _image;
}

- (void)setImage:(UIImage *)image {
    _image = image;
}

- (BOOL)isEnabled {
    return _enabled;
}

- (void)setEnabled:(BOOL)enabled {
    _enabled = enabled;
}

- (NSInteger)tag {
    return _tag;
}

- (void)setTag:(NSInteger)tag {
    _tag = tag;
}

- (UIEdgeInsets)imageInsets {
    return _imageInsets;
}

- (void)setImageInsets:(UIEdgeInsets)insets {
    _imageInsets = insets;
}

@end

@implementation UIBarButtonItem

- (void)gu_resync {
    if (_navOwner) {
        IOSGuestNavItemSetBarItem(
            _navOwner, _navSide, _title ? [_title UTF8String] : "",
            _systemItemSet ? _systemItem : -1, _style, _target,
            _action ? (const char *)_action : "");
        if (_image) {
            IOSGuestNavItemSetBarItemImage(
                _navOwner, _navSide, [_image->_name UTF8String],
                _image->_pointSize, _image->_weight, _image->_symbolScale,
                _image->_kind, _image->_hostToken);
        }
    }
}

- (void)setTitle:(NSString *)title {
    [super setTitle:title];
    [self gu_resync];
}

- (void)setImage:(UIImage *)image {
    [super setImage:image];
    [self gu_resync];
}

- (id)initWithTitle:(NSString *)title style:(NSInteger)style
             target:(id)target action:(SEL)action {
    self = [super init];
    if (!self) {
        return nil;
    }
    _title = title;
    _style = style;
    _target = target;
    _action = action;
    _enabled = YES;
    return self;
}

- (id)initWithImage:(UIImage *)image style:(NSInteger)style
             target:(id)target action:(SEL)action {
    self = [super init];
    if (!self) {
        return nil;
    }
    _image = image;
    _style = style;
    _target = target;
    _action = action;
    _enabled = YES;
    return self;
}

- (id)initWithBarButtonSystemItem:(NSInteger)systemItem
                           target:(id)target action:(SEL)action {
    self = [super init];
    if (!self) {
        return nil;
    }
    _systemItem = systemItem;
    _systemItemSet = YES;
    _target = target;
    _action = action;
    _enabled = YES;
    return self;
}

- (id)initWithCustomView:(UIView *)customView {
    self = [super init];
    if (!self) {
        return nil;
    }
    _customView = customView;
    _enabled = YES;
    return self;
}

- (NSInteger)style {
    return _style;
}

- (id)target {
    return _target;
}

- (void)setTarget:(id)target {
    _target = target;
    [self gu_resync];
}

- (SEL)action {
    return _action;
}

- (void)setAction:(SEL)action {
    _action = action;
    [self gu_resync];
}

- (UIView *)customView {
    return _customView;
}

- (void)setCustomView:(UIView *)view {
    _customView = view;
}

@end

// Mirror one navigation bar button item (side 0 left,
// 1 right) into the host navigation item.
static void gu_sync_bar_button_item(UIViewController *owner, NSInteger side,
                                    UIBarButtonItem *item) {
    if (!owner) {
        return;
    }
    if (!item) {
        IOSGuestNavItemClearBarItem(owner, side);
        return;
    }
    item->_navOwner = owner;
    item->_navSide = side;
    IOSGuestNavItemSetBarItem(
        owner, side, item->_title ? [item->_title UTF8String] : "",
        item->_systemItemSet ? item->_systemItem : -1, item->_style,
        item->_target, item->_action ? (const char *)item->_action : "");
    UIImage *image = item->_image;
    if (image) {
        IOSGuestNavItemSetBarItemImage(owner, side, [image->_name UTF8String],
                                       image->_pointSize, image->_weight,
                                       image->_symbolScale, image->_kind,
                                       image->_hostToken);
    }
}

@implementation UINavigationItem

- (NSString *)title {
    return _title;
}

- (void)setTitle:(NSString *)title {
    _title = title;
    if (_owner) {
        IOSGuestNavItemSetTitle(_owner, title ? [title UTF8String] : "",
                                title ? 1 : 0);
    }
}

- (NSString *)prompt {
    return _prompt;
}

- (void)setPrompt:(NSString *)prompt {
    _prompt = prompt;
}

- (BOOL)hidesBackButton {
    return _hidesBackButton;
}

- (void)setHidesBackButton:(BOOL)hides {
    _hidesBackButton = hides;
    if (_owner) {
        IOSGuestNavItemSetHidesBack(_owner, hides ? 1 : 0);
    }
}

- (UIBarButtonItem *)backBarButtonItem {
    return _backBarButtonItem;
}

- (void)setBackBarButtonItem:(UIBarButtonItem *)item {
    _backBarButtonItem = item;
    if (_owner) {
        IOSGuestNavItemSetBackTitle(
            _owner, item && item->_title ? [item->_title UTF8String] : "",
            item ? 1 : 0);
    }
}

- (UIBarButtonItem *)leftBarButtonItem {
    return _leftBarButtonItem;
}

- (void)setLeftBarButtonItem:(UIBarButtonItem *)item {
    _leftBarButtonItem = item;
    _leftBarButtonItems = item ? [NSArray arrayWithObject:item] : nil;
    gu_sync_bar_button_item(_owner, 0, item);
}

- (UIBarButtonItem *)rightBarButtonItem {
    return _rightBarButtonItem;
}

- (void)setRightBarButtonItem:(UIBarButtonItem *)item {
    _rightBarButtonItem = item;
    _rightBarButtonItems = item ? [NSArray arrayWithObject:item] : nil;
    gu_sync_bar_button_item(_owner, 1, item);
}

- (NSArray *)leftBarButtonItems {
    return _leftBarButtonItems;
}

- (void)setLeftBarButtonItems:(NSArray *)items {
    _leftBarButtonItems = items;
    _leftBarButtonItem = [items firstObject];
    gu_sync_bar_button_item(_owner, 0, _leftBarButtonItem);
}

- (NSArray *)rightBarButtonItems {
    return _rightBarButtonItems;
}

- (void)setRightBarButtonItems:(NSArray *)items {
    _rightBarButtonItems = items;
    _rightBarButtonItem = [items firstObject];
    gu_sync_bar_button_item(_owner, 1, _rightBarButtonItem);
}

- (UIView *)titleView {
    return _titleView;
}

- (void)setTitleView:(UIView *)view {
    _titleView = view;
}

- (NSInteger)largeTitleDisplayMode {
    return _largeTitleDisplayMode;
}

- (void)setLargeTitleDisplayMode:(NSInteger)mode {
    _largeTitleDisplayMode = mode;
    _largeTitleDisplayModeSet = YES;
}

@end

@implementation UITabBarItem

- (void)gu_syncToHost {
    if (!_owner) {
        return;
    }
    IOSGuestViewControllerSetTabItem(
        _owner, _title ? [_title UTF8String] : "",
        _badgeValue ? [_badgeValue UTF8String] : "", _badgeValue ? 1 : 0);
    if (_image) {
        IOSGuestViewControllerSetTabItemImage(
            _owner, 0, [_image->_name UTF8String], _image->_pointSize,
            _image->_weight, _image->_symbolScale, _image->_kind,
            _image->_hostToken);
    }
    if (_selectedImage) {
        IOSGuestViewControllerSetTabItemImage(
            _owner, 1, [_selectedImage->_name UTF8String],
            _selectedImage->_pointSize, _selectedImage->_weight,
            _selectedImage->_symbolScale, _selectedImage->_kind,
            _selectedImage->_hostToken);
    }
}

- (void)setTitle:(NSString *)title {
    [super setTitle:title];
    [self gu_syncToHost];
}

- (void)setImage:(UIImage *)image {
    [super setImage:image];
    [self gu_syncToHost];
}

- (id)initWithTitle:(NSString *)title image:(UIImage *)image tag:(NSInteger)tag {
    self = [super init];
    if (!self) {
        return nil;
    }
    _title = title;
    _image = image;
    _tag = tag;
    _enabled = YES;
    return self;
}

- (id)initWithTitle:(NSString *)title image:(UIImage *)image
      selectedImage:(UIImage *)selectedImage {
    self = [self initWithTitle:title image:image tag:0];
    if (self) {
        _selectedImage = selectedImage;
    }
    return self;
}

- (UIImage *)selectedImage {
    return _selectedImage;
}

- (void)setSelectedImage:(UIImage *)image {
    _selectedImage = image;
    [self gu_syncToHost];
}

- (NSString *)badgeValue {
    return _badgeValue;
}

- (void)setBadgeValue:(NSString *)value {
    _badgeValue = value;
    [self gu_syncToHost];
}

@end

// --- UIViewController -----------------------------------------

@implementation UIViewController

- (id)init {
    self = [super init];
    if (!self) {
        return nil;
    }
    _view = nil;
    _title = nil;
    _viewLoaded = NO;
    _appearing = NO;
    _parentViewController = nil;
    _presentedViewController = nil;
    _presentingViewController = nil;
    _childViewControllers = [NSMutableArray array];
    _navigationItem = nil;
    _tabBarItem = nil;
    _modalPresentationStyle = 0;
    _modalTransitionStyle = 0;
    _definesPresentationContext = NO;
    _providesPresentationContextTransitionStyle = NO;
    _isBeingPresented = NO;
    _isBeingDismissed = NO;
    _preferredContentSize = CGSizeMake(0, 0);
    _edgesForExtendedLayout = 15;
    _extendedLayoutIncludesOpaqueBars = NO;
    _editing = NO;
    _toolbarItems = nil;
    _restorationIdentifier = nil;
    _nibName = nil;
    _storyboard = nil;
    return self;
}

- (id)initWithNibName:(NSString *)nibName bundle:(NSBundle *)bundle {
    self = [self init];
    if (!self) {
        return nil;
    }
    _nibName = nibName;
    return self;
}

- (UIStoryboard *)storyboard {
    return _storyboard;
}

- (void)setStoryboard:(UIStoryboard *)storyboard {
    _storyboard = storyboard;
}

- (void)performSegueWithIdentifier:(NSString *)identifier sender:(id)sender {
    IOSGuestNibBridge(6, (long)self,
                      (long)(identifier ? [identifier UTF8String] : ""),
                      (long)sender);
}

- (void)prepareForSegue:(UIStoryboardSegue *)segue sender:(id)sender {
}

- (UIView *)view {
    if (!_view) {
        [self loadView];
    }
    return _view;
}

- (void)setView:(UIView *)view {
    _view = view;
    _viewLoaded = view != nil;
    IOSGuestViewControllerSetView(self, view);
}

- (void)loadView {
    if (_nibName) {
        long count = IOSGuestNibBridge(
            1, (long)[_nibName UTF8String], (long)self, 0);
        for (long i = 0; i < count; i++) {
            id top = (id)IOSGuestNibBridge(3, i, 0, 0);
            if (top && [top isKindOfClass:[UIView class]]) {
                [self setView:(UIView *)top];
                return;
            }
        }
    }
    UIView *view = [[UIView alloc]
        initWithFrame:[[UIScreen mainScreen] bounds]];
    [view setBackgroundColor:[UIColor whiteColor]];
    [self setView:view];
}

- (void)viewDidLoad {
    _viewLoaded = YES;
}

- (void)gu_forwardAppearance:(BOOL)appearing did:(BOOL)did animated:(BOOL)animated {
    // Containers let the host appearance cascade deliver to
    // their children; forwarding here too would double-fire.
    if (_guSuppressAppearanceForward) {
        return;
    }
    for (NSUInteger i = 0; i < [_childViewControllers count]; i++) {
        UIViewController *child = [_childViewControllers objectAtIndex:i];
        if (appearing && !did) {
            [child viewWillAppear:animated];
        } else if (appearing && did) {
            [child viewDidAppear:animated];
        } else if (!appearing && !did) {
            [child viewWillDisappear:animated];
        } else {
            [child viewDidDisappear:animated];
        }
    }
}

- (void)viewWillAppear:(BOOL)animated {
    _appearing = YES;
    [self gu_forwardAppearance:YES did:NO animated:animated];
}

- (void)viewDidAppear:(BOOL)animated {
    [self gu_forwardAppearance:YES did:YES animated:animated];
}

- (void)viewWillDisappear:(BOOL)animated {
    _appearing = NO;
    [self gu_forwardAppearance:NO did:NO animated:animated];
}

- (void)viewDidDisappear:(BOOL)animated {
    [self gu_forwardAppearance:NO did:YES animated:animated];
}

- (void)viewWillLayoutSubviews {
}

- (void)viewDidLayoutSubviews {
}

- (BOOL)isViewLoaded {
    return _viewLoaded;
}

- (UIView *)viewIfLoaded {
    return _viewLoaded ? _view : nil;
}

- (void)loadViewIfNeeded {
    if (!_viewLoaded) {
        [self view];
    }
}

- (NSString *)title {
    return _title;
}

- (void)setTitle:(NSString *)title {
    _title = title;
    IOSGuestViewControllerSetTitle(self, title ? [title UTF8String] : "");
    if (_navigationItem && !_navigationItem->_title) {
        [_navigationItem setTitle:title];
    }
    if (_tabBarItem && !_tabBarItem->_title) {
        [_tabBarItem setTitle:title];
    }
}

- (UIViewController *)parentViewController {
    return _parentViewController;
}

- (UIViewController *)presentedViewController {
    return _presentedViewController;
}

- (UIViewController *)presentingViewController {
    return _presentingViewController;
}

- (NSArray *)childViewControllers {
    return [NSArray arrayWithArray:_childViewControllers];
}

- (void)addChildViewController:(UIViewController *)child {
    if (!child || child == self) {
        return;
    }
    [child willMoveToParentViewController:self];
    if (child->_parentViewController) {
        [child removeFromParentViewController];
    }
    [_childViewControllers addObject:child];
    child->_parentViewController = self;
    [child didMoveToParentViewController:self];
}

- (void)removeFromParentViewController {
    UIViewController *parent = _parentViewController;
    if (!parent) {
        return;
    }
    [self willMoveToParentViewController:nil];
    [parent->_childViewControllers removeObject:self];
    _parentViewController = nil;
    [self didMoveToParentViewController:nil];
}

- (void)willMoveToParentViewController:(UIViewController *)parent {
}

- (void)didMoveToParentViewController:(UIViewController *)parent {
}

- (void)presentViewController:(UIViewController *)viewController
                     animated:(BOOL)animated
                   completion:(void (^)(void))completion {
    if (!viewController) {
        if (completion) {
            completion();
        }
        return;
    }
    _presentedViewController = viewController;
    viewController->_presentingViewController = self;
    viewController->_isBeingPresented = YES;
    UIView *presentedView = [viewController view];
    UIWindow *window = [[self view] window];
    [viewController viewWillAppear:animated];
    if (window && presentedView) {
        [presentedView setFrame:[window bounds]];
        [window addSubview:presentedView];
    }
    [viewController viewDidAppear:animated];
    viewController->_isBeingPresented = NO;
    if (completion) {
        completion();
    }
}

- (void)dismissViewControllerAnimated:(BOOL)animated
                           completion:(void (^)(void))completion {
    UIViewController *presented = _presentedViewController;
    if (!presented) {
        if (_presentingViewController) {
            [_presentingViewController dismissViewControllerAnimated:animated
                                                           completion:completion];
        } else if (completion) {
            completion();
        }
        return;
    }
    presented->_isBeingDismissed = YES;
    [presented viewWillDisappear:animated];
    [[presented viewIfLoaded] removeFromSuperview];
    [presented viewDidDisappear:animated];
    presented->_isBeingDismissed = NO;
    presented->_presentingViewController = nil;
    _presentedViewController = nil;
    if (completion) {
        completion();
    }
}

- (BOOL)isBeingPresented {
    return _isBeingPresented;
}

- (BOOL)isBeingDismissed {
    return _isBeingDismissed;
}

- (BOOL)isMovingToParentViewController {
    return NO;
}

- (BOOL)isMovingFromParentViewController {
    return NO;
}

- (id)navigationController {
    UIViewController *current = _parentViewController;
    while (current) {
        if ([current isKindOfClass:[UINavigationController class]]) {
            return current;
        }
        current = current->_parentViewController;
    }
    return nil;
}

- (id)tabBarController {
    UIViewController *current = self;
    while (current) {
        if ([current isKindOfClass:[UITabBarController class]]) {
            return current;
        }
        current = current->_parentViewController;
    }
    return nil;
}

- (id)splitViewController {
    return nil;
}

- (UINavigationItem *)navigationItem {
    if (!_navigationItem) {
        _navigationItem = [[UINavigationItem alloc] init];
        _navigationItem->_owner = self;
        [_navigationItem setTitle:_title];
    }
    return _navigationItem;
}

- (UITabBarItem *)tabBarItem {
    if (!_tabBarItem) {
        _tabBarItem = [[UITabBarItem alloc] initWithTitle:_title
                                                     image:nil
                                                       tag:0];
        _tabBarItem->_owner = self;
        [_tabBarItem gu_syncToHost];
    }
    return _tabBarItem;
}

- (void)setTabBarItem:(UITabBarItem *)item {
    _tabBarItem = item;
    if (item) {
        item->_owner = self;
        [item gu_syncToHost];
    }
}

- (void)didReceiveMemoryWarning {
}

- (NSInteger)preferredStatusBarStyle {
    return 0;
}

- (BOOL)prefersStatusBarHidden {
    return NO;
}

- (NSInteger)preferredStatusBarUpdateAnimation {
    return 0;
}

- (void)setNeedsStatusBarAppearanceUpdate {
}

- (BOOL)shouldAutorotate {
    return YES;
}

- (NSUInteger)supportedInterfaceOrientations {
    return 30;
}

- (NSInteger)preferredInterfaceOrientationForPresentation {
    return 1;
}

- (UITraitCollection *)traitCollection {
    return nil;
}

- (BOOL)definesPresentationContext {
    return _definesPresentationContext;
}

- (void)setDefinesPresentationContext:(BOOL)defines {
    _definesPresentationContext = defines;
}

- (BOOL)providesPresentationContextTransitionStyle {
    return _providesPresentationContextTransitionStyle;
}

- (void)setProvidesPresentationContextTransitionStyle:(BOOL)provides {
    _providesPresentationContextTransitionStyle = provides;
}

- (NSInteger)modalPresentationStyle {
    return _modalPresentationStyle;
}

- (void)setModalPresentationStyle:(NSInteger)style {
    _modalPresentationStyle = style;
}

- (NSInteger)modalTransitionStyle {
    return _modalTransitionStyle;
}

- (void)setModalTransitionStyle:(NSInteger)style {
    _modalTransitionStyle = style;
}

- (CGSize)preferredContentSize {
    return _preferredContentSize;
}

- (void)setPreferredContentSize:(CGSize)size {
    _preferredContentSize = size;
}

- (NSInteger)edgesForExtendedLayout {
    return _edgesForExtendedLayout;
}

- (void)setEdgesForExtendedLayout:(NSInteger)edges {
    _edgesForExtendedLayout = edges;
}

- (BOOL)extendedLayoutIncludesOpaqueBars {
    return _extendedLayoutIncludesOpaqueBars;
}

- (void)setExtendedLayoutIncludesOpaqueBars:(BOOL)includes {
    _extendedLayoutIncludesOpaqueBars = includes;
}

- (BOOL)isEditing {
    return _editing;
}

- (void)setEditing:(BOOL)editing animated:(BOOL)animated {
    _editing = editing;
}

- (NSArray *)toolbarItems {
    return _toolbarItems;
}

- (void)setToolbarItems:(NSArray *)items {
    _toolbarItems = items;
}

- (void)setToolbarItems:(NSArray *)items animated:(BOOL)animated {
    _toolbarItems = items;
}

- (NSString *)restorationIdentifier {
    return _restorationIdentifier;
}

- (void)setRestorationIdentifier:(NSString *)identifier {
    _restorationIdentifier = identifier;
}

- (NSString *)nibName {
    return _nibName;
}

- (NSBundle *)nibBundle {
    return nil;
}

- (void)beginAppearanceTransition:(BOOL)isAppearing animated:(BOOL)animated {
    if (isAppearing) {
        [self viewWillAppear:animated];
    } else {
        [self viewWillDisappear:animated];
    }
}

- (void)endAppearanceTransition {
    if (_appearing) {
        [self viewDidAppear:NO];
    } else {
        [self viewDidDisappear:NO];
    }
}

@end

// --- UIApplicationMain ----------------------------------------
//
// The guest export forwards to the host launch sequence
// (principal/delegate instantiation, lifecycle, main
// return), which stays host-side like the rest of process
// startup.

int UIApplicationMain(int argc, char **argv, NSString *principalClassName,
                      NSString *delegateClassName) {
    return IOSGuestApplicationMain(argc, argv, principalClassName,
                                   delegateClassName);
}

// --- Slice 2: Auto Layout solver ------------------------------
//
// Linear per-axis solving: each view's x/width and y/height
// come from equality constraints against known frames
// (superview bounds, layout guides, siblings), with
// intrinsic size filling an undetermined dimension and
// inequality constraints clamping the result. Views solve
// superview-first over a few passes so sibling chains
// converge.

static NSMutableArray *gu_active_constraints = nil;
static BOOL gu_solving = NO;

static void gu_install_constraint(NSLayoutConstraint *constraint) {
    if (!gu_active_constraints) {
        gu_active_constraints = [NSMutableArray array];
    }
    if (![gu_active_constraints containsObject:constraint]) {
        [gu_active_constraints addObject:constraint];
    }
}

static void gu_uninstall_constraint(NSLayoutConstraint *constraint) {
    [gu_active_constraints removeObject:constraint];
}

// Attribute coefficients for a frame (x, y, w, h) plus the
// item's layout margins. Returns the axis (0 x, 1 y) and
// writes value = a0 + a1*p + a2*q where (p, q) is (x, w)
// or (y, h).
static NSInteger gu_attr_coeffs(NSInteger attribute, UIEdgeInsets margins,
                                double *a0, double *a1, double *a2) {
    *a0 = 0;
    *a1 = 0;
    *a2 = 0;
    switch (attribute) {
    case 1: // Left
    case 5: // Leading
        *a1 = 1;
        return 0;
    case 2: // Right
    case 6: // Trailing
        *a1 = 1;
        *a2 = 1;
        return 0;
    case 7: // Width
        *a2 = 1;
        return 0;
    case 9: // CenterX
        *a1 = 1;
        *a2 = 0.5;
        return 0;
    case 13: // LeftMargin
    case 17: // LeadingMargin
        *a0 = margins.left;
        *a1 = 1;
        return 0;
    case 14: // RightMargin
    case 18: // TrailingMargin
        *a0 = -margins.right;
        *a1 = 1;
        *a2 = 1;
        return 0;
    case 19: // CenterXWithinMargins
        *a0 = (margins.left - margins.right) / 2;
        *a1 = 1;
        *a2 = 0.5;
        return 0;
    case 3: // Top
        *a1 = 1;
        return 1;
    case 4: // Bottom
        *a1 = 1;
        *a2 = 1;
        return 1;
    case 8: // Height
        *a2 = 1;
        return 1;
    case 10: // CenterY
        *a1 = 1;
        *a2 = 0.5;
        return 1;
    case 15: // TopMargin
        *a0 = margins.top;
        *a1 = 1;
        return 1;
    case 16: // BottomMargin
        *a0 = -margins.bottom;
        *a1 = 1;
        *a2 = 1;
        return 1;
    case 20: // CenterYWithinMargins
        *a0 = (margins.top - margins.bottom) / 2;
        *a1 = 1;
        *a2 = 0.5;
        return 1;
    case 11: // LastBaseline
    case 12: // FirstBaseline
        *a0 = -2;
        *a1 = 1;
        *a2 = 1;
        return 1;
    default:
        return -1;
    }
}

// The frame of `item` expressed in `ancestor` coordinates
// (ancestor nil: the item's superview coordinates).
static CGRect gu_frame_in_ancestor(UIView *item, UIView *ancestor) {
    CGRect frame = item->_frame;
    UIView *current = item->_superview;
    while (current && current != ancestor) {
        frame.origin.x += current->_frame.origin.x;
        frame.origin.y += current->_frame.origin.y;
        current = current->_superview;
    }
    return frame;
}

// The current value of an attribute on a known item,
// expressed in the solved view's superview coordinates.
static double gu_attr_value(id item, NSInteger attribute, UIView *superview) {
    CGRect frame;
    UIEdgeInsets margins = UIEdgeInsetsMake(0, 0, 0, 0);
    if ([item isKindOfClass:[UILayoutGuide class]]) {
        UILayoutGuide *guide = (UILayoutGuide *)item;
        frame = [guide layoutFrame];
        if (guide->_owningView && guide->_owningView != superview) {
            CGRect ownerFrame = gu_frame_in_ancestor(guide->_owningView, superview);
            frame.origin.x += ownerFrame.origin.x;
            frame.origin.y += ownerFrame.origin.y;
        }
    } else if ([item isKindOfClass:[UIView class]]) {
        UIView *view = (UIView *)item;
        margins = view->_layoutMargins;
        if (view == superview) {
            frame = CGRectMake(0, 0, view->_frame.size.width,
                               view->_frame.size.height);
        } else {
            frame = gu_frame_in_ancestor(view, superview);
        }
    } else {
        return 0;
    }
    double a0, a1, a2;
    NSInteger axis = gu_attr_coeffs(attribute, margins, &a0, &a1, &a2);
    if (axis == 0) {
        return a0 + a1 * frame.origin.x + a2 * frame.size.width;
    }
    return a0 + a1 * frame.origin.y + a2 * frame.size.height;
}

static NSInteger gu_view_depth(UIView *view) {
    NSInteger depth = 0;
    UIView *current = view;
    while (current && current->_superview) {
        depth++;
        current = current->_superview;
    }
    return depth;
}

// Solve one axis: equations a1*p + a2*q = rhs (equalities)
// plus inequality clamps. p0/q0 are the current values;
// intrinsic is the intrinsic size for q (-1 unknown).
static void gu_solve_axis(double eq[8][3], NSInteger eqCount,
                          double ineq[8][4], NSInteger ineqCount,
                          double intrinsic, double *p, double *q) {
    double p0 = *p;
    double q0 = *q;
    BOOL solved = NO;
    // Two independent equalities determine both unknowns.
    for (NSInteger i = 0; i < eqCount && !solved; i++) {
        for (NSInteger j = i + 1; j < eqCount && !solved; j++) {
            double det = eq[i][0] * eq[j][1] - eq[j][0] * eq[i][1];
            if (det > 1e-9 || det < -1e-9) {
                *p = (eq[i][2] * eq[j][1] - eq[j][2] * eq[i][1]) / det;
                *q = (eq[i][0] * eq[j][2] - eq[j][0] * eq[i][2]) / det;
                solved = YES;
            }
        }
    }
    if (!solved && eqCount > 0) {
        // One equation: prefer keeping q (size) from the
        // intrinsic size or current value, solve p; if the
        // equation is size-only, solve q and keep p.
        double a1 = eq[0][0];
        double a2 = eq[0][1];
        double rhs = eq[0][2];
        if (a1 > 1e-9 || a1 < -1e-9) {
            *q = intrinsic >= 0 ? intrinsic : q0;
            *p = (rhs - a2 * (*q)) / a1;
        } else if (a2 > 1e-9 || a2 < -1e-9) {
            *q = rhs / a2;
            *p = p0;
        }
        solved = YES;
    }
    if (!solved && intrinsic >= 0) {
        *q = intrinsic;
    }
    // Inequality clamps: a1*p + a2*q R rhs (R: -1 <=, 1 >=).
    for (NSInteger i = 0; i < ineqCount; i++) {
        double a1 = ineq[i][0];
        double a2 = ineq[i][1];
        double rhs = ineq[i][2];
        double relation = ineq[i][3];
        double value = a1 * (*p) + a2 * (*q);
        BOOL violated = relation > 0 ? value < rhs - 1e-9 : value > rhs + 1e-9;
        if (!violated) {
            continue;
        }
        if (a2 > 1e-9 || a2 < -1e-9) {
            if ((a1 > -1e-9 && a1 < 1e-9)) {
                *q = rhs / a2;
                continue;
            }
        }
        if (a1 > 1e-9 || a1 < -1e-9) {
            *p = (rhs - a2 * (*q)) / a1;
        }
    }
    if (*q < 0) {
        *q = 0;
    }
}

static void gu_solve_view(UIView *view) {
    UIView *superview = view->_superview;
    if (!superview) {
        return;
    }
    double eqX[8][3];
    double eqY[8][3];
    double ineqX[8][4];
    double ineqY[8][4];
    NSInteger eqXCount = 0, eqYCount = 0, ineqXCount = 0, ineqYCount = 0;
    BOOL any = NO;
    for (NSUInteger i = 0; i < [gu_active_constraints count]; i++) {
        NSLayoutConstraint *c = [gu_active_constraints objectAtIndex:i];
        if (!c->_active) {
            continue;
        }
        // Normalize so the solved view is on the left:
        // attr(view) R multiplier * attr(other) + constant.
        NSInteger viewAttr = 0;
        double rhs = 0;
        BOOL usable = NO;
        if (c->_firstItem == view) {
            viewAttr = c->_firstAttribute;
            if (c->_secondItem) {
                rhs = c->_multiplier *
                          gu_attr_value(c->_secondItem, c->_secondAttribute,
                                        superview) +
                      c->_constant;
            } else {
                rhs = c->_constant;
            }
            usable = YES;
        } else if (c->_secondItem == view && c->_multiplier != 0) {
            viewAttr = c->_secondAttribute;
            double other = gu_attr_value(c->_firstItem, c->_firstAttribute,
                                         superview);
            rhs = (other - c->_constant) / c->_multiplier;
            usable = YES;
        }
        if (!usable) {
            continue;
        }
        double a0, a1, a2;
        NSInteger axis =
            gu_attr_coeffs(viewAttr, view->_layoutMargins, &a0, &a1, &a2);
        if (axis < 0) {
            continue;
        }
        any = YES;
        rhs -= a0;
        if (c->_relation == 0) {
            if (axis == 0 && eqXCount < 8) {
                eqX[eqXCount][0] = a1;
                eqX[eqXCount][1] = a2;
                eqX[eqXCount][2] = rhs;
                eqXCount++;
            } else if (axis == 1 && eqYCount < 8) {
                eqY[eqYCount][0] = a1;
                eqY[eqYCount][1] = a2;
                eqY[eqYCount][2] = rhs;
                eqYCount++;
            }
        } else {
            double relation = c->_relation > 0 ? 1 : -1;
            if (axis == 0 && ineqXCount < 8) {
                ineqX[ineqXCount][0] = a1;
                ineqX[ineqXCount][1] = a2;
                ineqX[ineqXCount][2] = rhs;
                ineqX[ineqXCount][3] = relation;
                ineqXCount++;
            } else if (axis == 1 && ineqYCount < 8) {
                ineqY[ineqYCount][0] = a1;
                ineqY[ineqYCount][1] = a2;
                ineqY[ineqYCount][2] = rhs;
                ineqY[ineqYCount][3] = relation;
                ineqYCount++;
            }
        }
    }
    if (!any) {
        return;
    }
    CGSize intrinsic = [view intrinsicContentSize];
    double x = view->_frame.origin.x;
    double y = view->_frame.origin.y;
    double w = view->_frame.size.width;
    double h = view->_frame.size.height;
    gu_solve_axis(eqX, eqXCount, ineqX, ineqXCount, intrinsic.width, &x, &w);
    gu_solve_axis(eqY, eqYCount, ineqY, ineqYCount, intrinsic.height, &y, &h);
    CGRect solved = CGRectMake(x, y, w, h);
    if (!gu_rect_equal(view->_frame, solved)) {
        [view setFrame:solved];
    }
}

static void gu_solve_constraints(void) {
    if (gu_solving || !gu_active_constraints ||
        [gu_active_constraints count] == 0) {
        return;
    }
    gu_solving = YES;
    // Collect constrained views, shallowest first.
    NSMutableArray *views = [NSMutableArray array];
    for (NSUInteger i = 0; i < [gu_active_constraints count]; i++) {
        NSLayoutConstraint *c = [gu_active_constraints objectAtIndex:i];
        if (!c->_active) {
            continue;
        }
        id items[2] = {c->_firstItem, c->_secondItem};
        for (NSInteger k = 0; k < 2; k++) {
            if ([items[k] isKindOfClass:[UIView class]] &&
                ![views containsObject:items[k]]) {
                [views addObject:items[k]];
            }
        }
    }
    for (NSInteger pass = 0; pass < 3; pass++) {
        for (NSInteger depth = 0; depth <= 64; depth++) {
            for (NSUInteger i = 0; i < [views count]; i++) {
                UIView *view = [views objectAtIndex:i];
                if (gu_view_depth(view) == depth) {
                    gu_solve_view(view);
                }
            }
        }
    }
    gu_solving = NO;
}

// --- NSLayoutAnchor / NSLayoutConstraint / UILayoutGuide -----

@implementation NSLayoutAnchor

- (id)gu_initWithItem:(id)item attribute:(NSInteger)attribute {
    self = [super init];
    if (!self) {
        return nil;
    }
    _item = item;
    _attribute = attribute;
    return self;
}

- (NSLayoutConstraint *)gu_constraintWithAnchor:(NSLayoutAnchor *)anchor
                                       relation:(NSInteger)relation
                                     multiplier:(CGFloat)multiplier
                                       constant:(CGFloat)constant {
    return [NSLayoutConstraint constraintWithItem:_item
                                        attribute:_attribute
                                        relatedBy:relation
                                           toItem:anchor ? anchor->_item : nil
                                        attribute:anchor ? anchor->_attribute : 0
                                       multiplier:multiplier
                                         constant:constant];
}

- (NSLayoutConstraint *)constraintEqualToAnchor:(NSLayoutAnchor *)anchor {
    return [self gu_constraintWithAnchor:anchor relation:0 multiplier:1 constant:0];
}

- (NSLayoutConstraint *)constraintEqualToAnchor:(NSLayoutAnchor *)anchor
                                       constant:(CGFloat)constant {
    return [self gu_constraintWithAnchor:anchor relation:0 multiplier:1 constant:constant];
}

- (NSLayoutConstraint *)constraintGreaterThanOrEqualToAnchor:(NSLayoutAnchor *)anchor {
    return [self gu_constraintWithAnchor:anchor relation:1 multiplier:1 constant:0];
}

- (NSLayoutConstraint *)constraintGreaterThanOrEqualToAnchor:(NSLayoutAnchor *)anchor
                                                    constant:(CGFloat)constant {
    return [self gu_constraintWithAnchor:anchor relation:1 multiplier:1 constant:constant];
}

- (NSLayoutConstraint *)constraintLessThanOrEqualToAnchor:(NSLayoutAnchor *)anchor {
    return [self gu_constraintWithAnchor:anchor relation:-1 multiplier:1 constant:0];
}

- (NSLayoutConstraint *)constraintLessThanOrEqualToAnchor:(NSLayoutAnchor *)anchor
                                                 constant:(CGFloat)constant {
    return [self gu_constraintWithAnchor:anchor relation:-1 multiplier:1 constant:constant];
}

- (NSLayoutConstraint *)constraintEqualToConstant:(CGFloat)constant {
    return [self gu_constraintWithAnchor:nil relation:0 multiplier:1 constant:constant];
}

- (NSLayoutConstraint *)constraintGreaterThanOrEqualToConstant:(CGFloat)constant {
    return [self gu_constraintWithAnchor:nil relation:1 multiplier:1 constant:constant];
}

- (NSLayoutConstraint *)constraintLessThanOrEqualToConstant:(CGFloat)constant {
    return [self gu_constraintWithAnchor:nil relation:-1 multiplier:1 constant:constant];
}

- (NSLayoutConstraint *)constraintEqualToAnchor:(NSLayoutAnchor *)anchor
                                     multiplier:(CGFloat)multiplier {
    return [self gu_constraintWithAnchor:anchor relation:0 multiplier:multiplier constant:0];
}

- (NSLayoutConstraint *)constraintEqualToAnchor:(NSLayoutAnchor *)anchor
                                     multiplier:(CGFloat)multiplier
                                       constant:(CGFloat)constant {
    return [self gu_constraintWithAnchor:anchor relation:0 multiplier:multiplier constant:constant];
}

- (NSLayoutConstraint *)constraintGreaterThanOrEqualToAnchor:(NSLayoutAnchor *)anchor
                                                  multiplier:(CGFloat)multiplier
                                                    constant:(CGFloat)constant {
    return [self gu_constraintWithAnchor:anchor relation:1 multiplier:multiplier constant:constant];
}

- (NSLayoutConstraint *)constraintLessThanOrEqualToAnchor:(NSLayoutAnchor *)anchor
                                               multiplier:(CGFloat)multiplier
                                                 constant:(CGFloat)constant {
    return [self gu_constraintWithAnchor:anchor relation:-1 multiplier:multiplier constant:constant];
}

@end

@implementation NSLayoutConstraint

+ (NSLayoutConstraint *)constraintWithItem:(id)view1
                                 attribute:(NSInteger)attribute1
                                 relatedBy:(NSInteger)relation
                                    toItem:(id)view2
                                 attribute:(NSInteger)attribute2
                                multiplier:(CGFloat)multiplier
                                  constant:(CGFloat)constant {
    NSLayoutConstraint *constraint = [[self alloc] init];
    if (!constraint) {
        return nil;
    }
    constraint->_firstItem = view1;
    constraint->_firstAttribute = attribute1;
    constraint->_relation = relation;
    constraint->_secondItem = view2;
    constraint->_secondAttribute = attribute2;
    constraint->_multiplier = multiplier;
    constraint->_constant = constant;
    constraint->_priority = 1000;
    constraint->_active = NO;
    return constraint;
}

+ (void)activateConstraints:(NSArray *)constraints {
    for (NSUInteger i = 0; i < [constraints count]; i++) {
        NSLayoutConstraint *constraint = [constraints objectAtIndex:i];
        constraint->_active = YES;
        gu_install_constraint(constraint);
    }
    gu_solve_constraints();
}

+ (void)deactivateConstraints:(NSArray *)constraints {
    for (NSUInteger i = 0; i < [constraints count]; i++) {
        NSLayoutConstraint *constraint = [constraints objectAtIndex:i];
        constraint->_active = NO;
        gu_uninstall_constraint(constraint);
    }
    gu_solve_constraints();
}

- (id)firstItem {
    return _firstItem;
}

- (NSInteger)firstAttribute {
    return _firstAttribute;
}

- (NSInteger)relation {
    return _relation;
}

- (id)secondItem {
    return _secondItem;
}

- (NSInteger)secondAttribute {
    return _secondAttribute;
}

- (CGFloat)multiplier {
    return _multiplier;
}

- (CGFloat)constant {
    return _constant;
}

- (void)setConstant:(CGFloat)constant {
    _constant = constant;
    gu_solve_constraints();
}

- (CGFloat)priority {
    return _priority;
}

- (void)setPriority:(CGFloat)priority {
    _priority = priority;
}

- (BOOL)isActive {
    return _active;
}

- (void)setActive:(BOOL)active {
    _active = active;
    if (active) {
        gu_install_constraint(self);
    } else {
        gu_uninstall_constraint(self);
    }
    gu_solve_constraints();
}

- (NSString *)identifier {
    return _identifier;
}

- (void)setIdentifier:(NSString *)identifier {
    _identifier = identifier;
}

@end

@implementation UILayoutGuide

- (UIView *)owningView {
    return _owningView;
}

- (CGRect)layoutFrame {
    if (!_owningView) {
        return CGRectMake(0, 0, 0, 0);
    }
    UIEdgeInsets insets = [_owningView safeAreaInsets];
    CGRect bounds = [_owningView bounds];
    return CGRectMake(bounds.origin.x + insets.left,
                      bounds.origin.y + insets.top,
                      bounds.size.width - insets.left - insets.right,
                      bounds.size.height - insets.top - insets.bottom);
}

- (NSString *)identifier {
    return _identifier;
}

- (void)setIdentifier:(NSString *)identifier {
    _identifier = identifier;
}

- (NSLayoutAnchor *)gu_anchor:(NSInteger)attribute {
    return [[NSLayoutAnchor alloc] gu_initWithItem:self attribute:attribute];
}

- (NSLayoutAnchor *)leftAnchor {
    return [self gu_anchor:1];
}

- (NSLayoutAnchor *)rightAnchor {
    return [self gu_anchor:2];
}

- (NSLayoutAnchor *)topAnchor {
    return [self gu_anchor:3];
}

- (NSLayoutAnchor *)bottomAnchor {
    return [self gu_anchor:4];
}

- (NSLayoutAnchor *)leadingAnchor {
    return [self gu_anchor:5];
}

- (NSLayoutAnchor *)trailingAnchor {
    return [self gu_anchor:6];
}

- (NSLayoutAnchor *)widthAnchor {
    return [self gu_anchor:7];
}

- (NSLayoutAnchor *)heightAnchor {
    return [self gu_anchor:8];
}

- (NSLayoutAnchor *)centerXAnchor {
    return [self gu_anchor:9];
}

- (NSLayoutAnchor *)centerYAnchor {
    return [self gu_anchor:10];
}

@end

@implementation UIView (GuestAnchors)

- (NSLayoutAnchor *)gu_anchor:(NSInteger)attribute {
    return [[NSLayoutAnchor alloc] gu_initWithItem:self attribute:attribute];
}

- (NSLayoutAnchor *)leftAnchor {
    return [self gu_anchor:1];
}

- (NSLayoutAnchor *)rightAnchor {
    return [self gu_anchor:2];
}

- (NSLayoutAnchor *)topAnchor {
    return [self gu_anchor:3];
}

- (NSLayoutAnchor *)bottomAnchor {
    return [self gu_anchor:4];
}

- (NSLayoutAnchor *)leadingAnchor {
    return [self gu_anchor:5];
}

- (NSLayoutAnchor *)trailingAnchor {
    return [self gu_anchor:6];
}

- (NSLayoutAnchor *)widthAnchor {
    return [self gu_anchor:7];
}

- (NSLayoutAnchor *)heightAnchor {
    return [self gu_anchor:8];
}

- (NSLayoutAnchor *)centerXAnchor {
    return [self gu_anchor:9];
}

- (NSLayoutAnchor *)centerYAnchor {
    return [self gu_anchor:10];
}

- (NSLayoutAnchor *)firstBaselineAnchor {
    return [self gu_anchor:12];
}

- (NSLayoutAnchor *)lastBaselineAnchor {
    return [self gu_anchor:11];
}

- (UILayoutGuide *)safeAreaLayoutGuide {
    UILayoutGuide *guide = [[UILayoutGuide alloc] init];
    guide->_owningView = self;
    return guide;
}

@end

// --- UIScrollView ---------------------------------------------

@implementation UIScrollView

- (id)initWithFrame:(CGRect)frame {
    self = [super initWithFrame:frame];
    if (!self) {
        return nil;
    }
    _contentOffset = CGPointMake(0, 0);
    _contentSize = CGSizeMake(0, 0);
    _contentInset = UIEdgeInsetsMake(0, 0, 0, 0);
    _adjustedContentInset = UIEdgeInsetsMake(0, 0, 0, 0);
    _scrollEnabled = YES;
    _pagingEnabled = NO;
    _bounces = YES;
    _alwaysBounceVertical = NO;
    _alwaysBounceHorizontal = NO;
    _showsVerticalScrollIndicator = YES;
    _showsHorizontalScrollIndicator = YES;
    _indicatorStyle = 0;
    _decelerationRate = 0.998;
    _minimumZoomScale = 1;
    _maximumZoomScale = 1;
    _zoomScale = 1;
    _bouncesZoom = YES;
    _delaysContentTouches = YES;
    _canCancelContentTouches = YES;
    _keyboardDismissMode = 0;
    _contentInsetAdjustmentBehavior = 0;
    _directionalLockEnabled = NO;
    _scrollsToTop = YES;
    _explicitContentSize = NO;
    return self;
}

- (void)gu_bridgePropsA {
    IOSGuestScrollSetPropsA(self, _pagingEnabled ? 1 : 0, _bounces ? 1 : 0,
                            _alwaysBounceVertical ? 1 : 0,
                            _alwaysBounceHorizontal ? 1 : 0,
                            _scrollEnabled ? 1 : 0,
                            _showsVerticalScrollIndicator ? 1 : 0,
                            _showsHorizontalScrollIndicator ? 1 : 0);
}

- (void)gu_bridgePropsB {
    IOSGuestScrollSetPropsB(self, _indicatorStyle, _decelerationRate,
                            _keyboardDismissMode,
                            _contentInsetAdjustmentBehavior,
                            _directionalLockEnabled ? 1 : 0,
                            _delaysContentTouches ? 1 : 0,
                            _canCancelContentTouches ? 1 : 0);
}

- (void)gu_recomputeAdjustedInset {
    if (_contentInsetAdjustmentBehavior == UIScrollViewContentInsetAdjustmentNever) {
        _adjustedContentInset = _contentInset;
        return;
    }
    UIEdgeInsets safe = [self safeAreaInsets];
    _adjustedContentInset = UIEdgeInsetsMake(_contentInset.top + safe.top,
                                             _contentInset.left + safe.left,
                                             _contentInset.bottom + safe.bottom,
                                             _contentInset.right + safe.right);
}

- (CGPoint)gu_clampedOffset:(CGPoint)offset {
    CGSize content = [self contentSize];
    CGFloat minX = -_adjustedContentInset.left;
    CGFloat minY = -_adjustedContentInset.top;
    CGFloat maxX = content.width - _frame.size.width + _adjustedContentInset.right;
    CGFloat maxY = content.height - _frame.size.height + _adjustedContentInset.bottom;
    if (maxX < minX) {
        maxX = minX;
    }
    if (maxY < minY) {
        maxY = minY;
    }
    return CGPointMake(gu_clamp(offset.x, minX, maxX),
                       gu_clamp(offset.y, minY, maxY));
}

- (CGPoint)contentOffset {
    return _contentOffset;
}

- (void)setContentOffset:(CGPoint)offset {
    [self setContentOffset:offset animated:NO];
}

- (void)setContentOffset:(CGPoint)offset animated:(BOOL)animated {
    CGPoint clamped = [self gu_clampedOffset:offset];
    _contentOffset = clamped;
    _boundsOrigin = clamped;
    IOSGuestScrollSetContentOffset(self, clamped.x, clamped.y);
}

- (CGSize)contentSize {
    if (_explicitContentSize) {
        return _contentSize;
    }
    CGFloat width = 0;
    CGFloat height = 0;
    for (NSUInteger childIndex = 0; childIndex < [_subviews count]; childIndex++) {
        UIView *child = [_subviews objectAtIndex:childIndex];
        CGRect frame = [child frame];
        if (frame.origin.x + frame.size.width > width) {
            width = frame.origin.x + frame.size.width;
        }
        if (frame.origin.y + frame.size.height > height) {
            height = frame.origin.y + frame.size.height;
        }
    }
    return CGSizeMake(width, height);
}

- (void)setContentSize:(CGSize)size {
    _contentSize = size;
    _explicitContentSize = YES;
    IOSGuestScrollSetContentSize(self, size.width, size.height);
}

- (UIEdgeInsets)contentInset {
    return _contentInset;
}

- (void)setContentInset:(UIEdgeInsets)inset {
    _contentInset = inset;
    [self gu_recomputeAdjustedInset];
    IOSGuestScrollSetInset(self, inset.top, inset.left, inset.bottom, inset.right);
}

- (UIEdgeInsets)adjustedContentInset {
    [self gu_recomputeAdjustedInset];
    return _adjustedContentInset;
}

- (BOOL)isScrollEnabled {
    return _scrollEnabled;
}

- (void)setScrollEnabled:(BOOL)enabled {
    _scrollEnabled = enabled;
    [self gu_bridgePropsA];
}

- (BOOL)isPagingEnabled {
    return _pagingEnabled;
}

- (void)setPagingEnabled:(BOOL)enabled {
    _pagingEnabled = enabled;
    [self gu_bridgePropsA];
}

- (BOOL)bounces {
    return _bounces;
}

- (void)setBounces:(BOOL)bounces {
    _bounces = bounces;
    [self gu_bridgePropsA];
}

- (BOOL)alwaysBounceVertical {
    return _alwaysBounceVertical;
}

- (void)setAlwaysBounceVertical:(BOOL)always {
    _alwaysBounceVertical = always;
    [self gu_bridgePropsA];
}

- (BOOL)alwaysBounceHorizontal {
    return _alwaysBounceHorizontal;
}

- (void)setAlwaysBounceHorizontal:(BOOL)always {
    _alwaysBounceHorizontal = always;
    [self gu_bridgePropsA];
}

- (BOOL)showsVerticalScrollIndicator {
    return _showsVerticalScrollIndicator;
}

- (void)setShowsVerticalScrollIndicator:(BOOL)shows {
    _showsVerticalScrollIndicator = shows;
    [self gu_bridgePropsA];
}

- (BOOL)showsHorizontalScrollIndicator {
    return _showsHorizontalScrollIndicator;
}

- (void)setShowsHorizontalScrollIndicator:(BOOL)shows {
    _showsHorizontalScrollIndicator = shows;
    [self gu_bridgePropsA];
}

- (NSInteger)indicatorStyle {
    return _indicatorStyle;
}

- (void)setIndicatorStyle:(NSInteger)style {
    _indicatorStyle = style;
    [self gu_bridgePropsB];
}

- (CGFloat)decelerationRate {
    return _decelerationRate;
}

- (void)setDecelerationRate:(CGFloat)rate {
    _decelerationRate = rate;
    [self gu_bridgePropsB];
}

- (id)delegate {
    return _delegate;
}

- (void)setDelegate:(id)delegate {
    _delegate = delegate;
    IOSGuestScrollSetDelegate(self, delegate);
}

- (BOOL)isDragging {
    return _dragging;
}

- (BOOL)isTracking {
    return _tracking;
}

- (BOOL)isDecelerating {
    return _decelerating;
}

- (CGFloat)minimumZoomScale {
    return _minimumZoomScale;
}

- (void)setMinimumZoomScale:(CGFloat)scale {
    _minimumZoomScale = scale;
    IOSGuestScrollSetZoomRange(self, _minimumZoomScale, _maximumZoomScale,
                               _bouncesZoom ? 1 : 0);
}

- (CGFloat)maximumZoomScale {
    return _maximumZoomScale;
}

- (void)setMaximumZoomScale:(CGFloat)scale {
    _maximumZoomScale = scale;
    IOSGuestScrollSetZoomRange(self, _minimumZoomScale, _maximumZoomScale,
                               _bouncesZoom ? 1 : 0);
}

- (CGFloat)zoomScale {
    return _zoomScale;
}

- (void)setZoomScale:(CGFloat)scale {
    [self setZoomScale:scale animated:NO];
}

- (void)setZoomScale:(CGFloat)scale animated:(BOOL)animated {
    _zoomScale = gu_clamp(scale, _minimumZoomScale, _maximumZoomScale);
    IOSGuestScrollSetZoom(self, _zoomScale, animated ? 1 : 0);
}

- (BOOL)bouncesZoom {
    return _bouncesZoom;
}

- (void)setBouncesZoom:(BOOL)bounces {
    _bouncesZoom = bounces;
    IOSGuestScrollSetZoomRange(self, _minimumZoomScale, _maximumZoomScale,
                               bounces ? 1 : 0);
}

- (BOOL)delaysContentTouches {
    return _delaysContentTouches;
}

- (void)setDelaysContentTouches:(BOOL)delays {
    _delaysContentTouches = delays;
    [self gu_bridgePropsB];
}

- (BOOL)canCancelContentTouches {
    return _canCancelContentTouches;
}

- (void)setCanCancelContentTouches:(BOOL)can {
    _canCancelContentTouches = can;
    [self gu_bridgePropsB];
}

- (NSInteger)keyboardDismissMode {
    return _keyboardDismissMode;
}

- (void)setKeyboardDismissMode:(NSInteger)mode {
    _keyboardDismissMode = mode;
    [self gu_bridgePropsB];
}

- (NSInteger)contentInsetAdjustmentBehavior {
    return _contentInsetAdjustmentBehavior;
}

- (void)setContentInsetAdjustmentBehavior:(NSInteger)behavior {
    _contentInsetAdjustmentBehavior = behavior;
    [self gu_recomputeAdjustedInset];
    [self gu_bridgePropsB];
}

- (BOOL)isDirectionalLockEnabled {
    return _directionalLockEnabled;
}

- (void)setDirectionalLockEnabled:(BOOL)enabled {
    _directionalLockEnabled = enabled;
    [self gu_bridgePropsB];
}

- (BOOL)scrollsToTop {
    return _scrollsToTop;
}

- (void)setScrollsToTop:(BOOL)scrolls {
    _scrollsToTop = scrolls;
}

- (UIView *)refreshControl {
    return _refreshControl;
}

- (void)setRefreshControl:(UIView *)control {
    _refreshControl = control;
    IOSGuestScrollSetRefresh(self, control);
}

- (id)panGestureRecognizer {
    return nil;
}

- (id)pinchGestureRecognizer {
    return nil;
}

// Host touch-scroll sync: the host touch pipeline owns the
// live offset; it pushes the result here before delegate
// callbacks so scrollViewDidScroll: reads the true offset.
- (void)gu_syncScrollOffsetX:(CGFloat)x y:(CGFloat)y dragging:(NSInteger)dragging
                decelerating:(NSInteger)decelerating tracking:(NSInteger)tracking
                   zoomScale:(CGFloat)zoomScale {
    _contentOffset = CGPointMake(x, y);
    _boundsOrigin = CGPointMake(x, y);
    _dragging = dragging != 0;
    _decelerating = decelerating != 0;
    _tracking = tracking != 0;
    _zoomScale = zoomScale;
}

- (void)scrollRectToVisible:(CGRect)rect animated:(BOOL)animated {
    CGFloat x = _contentOffset.x;
    CGFloat y = _contentOffset.y;
    CGFloat width = _frame.size.width;
    CGFloat height = _frame.size.height;
    if (rect.origin.x < x) {
        x = rect.origin.x;
    } else if (rect.origin.x + rect.size.width > x + width) {
        x = rect.origin.x + rect.size.width - width;
    }
    if (rect.origin.y < y) {
        y = rect.origin.y;
    } else if (rect.origin.y + rect.size.height > y + height) {
        y = rect.origin.y + rect.size.height - height;
    }
    if (x < 0) {
        x = 0;
    }
    if (y < 0) {
        y = 0;
    }
    [self setContentOffset:CGPointMake(x, y) animated:animated];
}

- (void)flashScrollIndicators {
}

@end

// --- Bars -----------------------------------------------------

static void gu_bridge_bar_tint(id bar, UIColor *color) {
    double r = 0, g = 0, b = 0, a = 0;
    NSInteger has = 0;
    if (color && [color getRed:&r green:&g blue:&b alpha:&a]) {
        has = 1;
    }
    IOSGuestBarSetBarTintColor(bar, r, g, b, a, has);
}

@implementation UINavigationBar

- (id)initWithFrame:(CGRect)frame {
    self = [super initWithFrame:frame];
    if (!self) {
        return nil;
    }
    _items = [NSMutableArray array];
    _isTranslucent = YES;
    return self;
}

- (NSArray *)items {
    return [NSArray arrayWithArray:_items];
}

- (void)setItems:(NSArray *)items {
    [self setItems:items animated:NO];
}

- (void)setItems:(NSArray *)items animated:(BOOL)animated {
    _items = [NSMutableArray arrayWithArray:items];
}

- (UINavigationItem *)topItem {
    return [_items lastObject];
}

- (UINavigationItem *)backItem {
    if ([_items count] < 2) {
        return nil;
    }
    return [_items objectAtIndex:[_items count] - 2];
}

- (void)pushNavigationItem:(UINavigationItem *)item animated:(BOOL)animated {
    if (item) {
        [_items addObject:item];
    }
}

- (UINavigationItem *)popNavigationItemAnimated:(BOOL)animated {
    UINavigationItem *item = [_items lastObject];
    if (item) {
        [_items removeLastObject];
    }
    return item;
}

- (UIColor *)barTintColor {
    return _barTintColor;
}

- (void)setBarTintColor:(UIColor *)color {
    _barTintColor = color;
    gu_bridge_bar_tint(self, color);
}

- (NSDictionary *)titleTextAttributes {
    return _titleTextAttributes;
}

- (void)setTitleTextAttributes:(NSDictionary *)attributes {
    _titleTextAttributes = attributes;
}

- (NSDictionary *)largeTitleTextAttributes {
    return _largeTitleTextAttributes;
}

- (void)setLargeTitleTextAttributes:(NSDictionary *)attributes {
    _largeTitleTextAttributes = attributes;
}

- (BOOL)prefersLargeTitles {
    return _prefersLargeTitles;
}

- (void)setPrefersLargeTitles:(BOOL)prefers {
    _prefersLargeTitles = prefers;
}

- (BOOL)isTranslucent {
    return _isTranslucent;
}

- (void)setTranslucent:(BOOL)translucent {
    _isTranslucent = translucent;
}

- (UIImage *)shadowImage {
    return _shadowImage;
}

- (void)setShadowImage:(UIImage *)image {
    _shadowImage = image;
}

- (UIImage *)backgroundImageForBarMetrics:(NSInteger)metrics {
    return _backgroundImage;
}

- (void)setBackgroundImage:(UIImage *)image forBarMetrics:(NSInteger)metrics {
    _backgroundImage = image;
}

- (id)delegate {
    return _delegate;
}

- (void)setDelegate:(id)delegate {
    _delegate = delegate;
}

@end

@implementation UIToolbar

- (id)initWithFrame:(CGRect)frame {
    self = [super initWithFrame:frame];
    if (!self) {
        return nil;
    }
    _isTranslucent = YES;
    return self;
}

- (NSArray *)items {
    return _items;
}

- (void)setItems:(NSArray *)items {
    [self setItems:items animated:NO];
}

- (void)setItems:(NSArray *)items animated:(BOOL)animated {
    _items = items;
}

- (UIColor *)barTintColor {
    return _barTintColor;
}

- (void)setBarTintColor:(UIColor *)color {
    _barTintColor = color;
    gu_bridge_bar_tint(self, color);
}

- (BOOL)isTranslucent {
    return _isTranslucent;
}

- (void)setTranslucent:(BOOL)translucent {
    _isTranslucent = translucent;
}

- (UIImage *)shadowImage {
    return _shadowImage;
}

- (void)setShadowImage:(UIImage *)image {
    _shadowImage = image;
}

- (id)delegate {
    return _delegate;
}

- (void)setDelegate:(id)delegate {
    _delegate = delegate;
}

@end

@implementation UITabBar

- (id)initWithFrame:(CGRect)frame {
    self = [super initWithFrame:frame];
    if (!self) {
        return nil;
    }
    _isTranslucent = YES;
    return self;
}

- (NSArray *)items {
    return _items;
}

- (void)setItems:(NSArray *)items {
    [self setItems:items animated:NO];
}

- (void)setItems:(NSArray *)items animated:(BOOL)animated {
    _items = items;
}

- (UITabBarItem *)selectedItem {
    return _selectedItem;
}

- (void)setSelectedItem:(UITabBarItem *)item {
    _selectedItem = item;
    if (_delegate &&
        [_delegate respondsToSelector:@selector(tabBar:didSelectItem:)]) {
        [_delegate tabBar:self didSelectItem:item];
    }
}

- (UIColor *)barTintColor {
    return _barTintColor;
}

- (void)setBarTintColor:(UIColor *)color {
    _barTintColor = color;
    gu_bridge_bar_tint(self, color);
}

- (UIColor *)unselectedItemTintColor {
    return _unselectedItemTintColor;
}

- (void)setUnselectedItemTintColor:(UIColor *)color {
    _unselectedItemTintColor = color;
}

- (BOOL)isTranslucent {
    return _isTranslucent;
}

- (void)setTranslucent:(BOOL)translucent {
    _isTranslucent = translucent;
}

- (UIImage *)shadowImage {
    return _shadowImage;
}

- (void)setShadowImage:(UIImage *)image {
    _shadowImage = image;
}

- (UIImage *)backgroundImage {
    return _backgroundImage;
}

- (void)setBackgroundImage:(UIImage *)image {
    _backgroundImage = image;
}

- (id)delegate {
    return _delegate;
}

- (void)setDelegate:(id)delegate {
    _delegate = delegate;
}

@end

// --- Containers ------------------------------------------------

// Containment without callbacks: the host container queues
// willMove/didMove and appearance events, delivered to the
// guest controllers exactly once by the drain.
static void gu_container_attach(UIViewController *parent,
                                UIViewController *child) {
    if (!parent || !child) {
        return;
    }
    if (child->_parentViewController &&
        child->_parentViewController != parent) {
        [child->_parentViewController->_childViewControllers
            removeObject:child];
    }
    if (![parent->_childViewControllers containsObject:child]) {
        [parent->_childViewControllers addObject:child];
    }
    child->_parentViewController = parent;
}

static void gu_container_detach(UIViewController *parent,
                                UIViewController *child) {
    if (!parent || !child) {
        return;
    }
    [parent->_childViewControllers removeObject:child];
    if (child->_parentViewController == parent) {
        child->_parentViewController = nil;
    }
}

// Pull the guest view's frame from the host mirror after a
// container attach so guest layout sees the content size.
static void gu_sync_view_frame(UIView *view) {
    if (!view) {
        return;
    }
    CGRect frame = IOSGuestViewSyncFrame(view);
    if (frame.size.width > 0 && frame.size.height > 0 &&
        !gu_rect_equal(view->_frame, frame)) {
        CGSize oldSize = view->_frame.size;
        view->_frame = frame;
        [view gu_autoresizeSubviewsFromSize:oldSize];
        [view setNeedsLayout];
        gu_solve_constraints();
    }
}

@implementation UINavigationController

- (id)init {
    self = [super init];
    if (!self) {
        return nil;
    }
    _viewControllers = [NSMutableArray array];
    _guSuppressAppearanceForward = YES;
    return self;
}

- (id)initWithRootViewController:(UIViewController *)rootViewController {
    self = [self init];
    if (!self) {
        return nil;
    }
    if (rootViewController) {
        [self setViewControllers:[NSArray arrayWithObject:rootViewController]
                        animated:NO];
    }
    return self;
}

- (id)initWithNavigationBarClass:(Class)navigationBarClass
                    toolbarClass:(Class)toolbarClass {
    return [self init];
}

- (void)loadView {
    UIView *view = [[UIView alloc]
        initWithFrame:[[UIScreen mainScreen] bounds]];
    [view setBackgroundColor:[UIColor whiteColor]];
    [self setView:view];
    CGRect bounds = [view bounds];
    _navigationBar = [[UINavigationBar alloc]
        initWithFrame:CGRectMake(0, 0, bounds.size.width, 91)];
    _toolbar = [[UIToolbar alloc]
        initWithFrame:CGRectMake(0, bounds.size.height - 44,
                                 bounds.size.width, 44)];
    [_toolbar setHidden:YES];
    IOSGuestNavLinkBar(self, _navigationBar, _toolbar);
    [view addSubview:_navigationBar];
    [view addSubview:_toolbar];
    [self gu_syncHierarchy];
    // Items pushed before the view loaded land on the bar.
    for (NSUInteger i = 0; i < [_viewControllers count]; i++) {
        UIViewController *child = [_viewControllers objectAtIndex:i];
        [_navigationBar pushNavigationItem:[child navigationItem] animated:NO];
    }
}

- (void)gu_syncHierarchy {
    UIView *view = [self viewIfLoaded];
    if (!view) {
        return;
    }
    UIViewController *top = [self topViewController];
    for (NSUInteger i = 0; i < [_viewControllers count]; i++) {
        UIViewController *child = [_viewControllers objectAtIndex:i];
        if (child != top) {
            [[child viewIfLoaded] removeFromSuperview];
        }
    }
    UIView *topView = [top viewIfLoaded];
    if (topView) {
        if (_navigationBar) {
            [view insertSubview:topView belowSubview:_navigationBar];
        } else {
            [view insertSubview:topView atIndex:0];
        }
        gu_sync_view_frame(topView);
    }
}

- (NSArray *)viewControllers {
    return [NSArray arrayWithArray:_viewControllers];
}

- (void)setViewControllers:(NSArray *)viewControllers {
    [self setViewControllers:viewControllers animated:NO];
}

- (void)setViewControllers:(NSArray *)viewControllers animated:(BOOL)animated {
    NSArray *old = _viewControllers;
    _viewControllers = [NSMutableArray arrayWithArray:viewControllers];
    for (NSUInteger i = 0; i < [old count]; i++) {
        UIViewController *child = [old objectAtIndex:i];
        if (![_viewControllers containsObject:child]) {
            gu_container_detach(self, child);
        }
    }
    for (NSUInteger i = 0; i < [_viewControllers count]; i++) {
        gu_container_attach(self, [_viewControllers objectAtIndex:i]);
    }
    NSUInteger count = [_viewControllers count];
    id buffer[128];
    if (count > 128) {
        count = 128;
    }
    for (NSUInteger i = 0; i < count; i++) {
        buffer[i] = [_viewControllers objectAtIndex:i];
    }
    IOSGuestNavSetStack(self, buffer, (NSInteger)count, animated ? 1 : 0);
    if (_navigationBar) {
        NSMutableArray *items = [NSMutableArray array];
        for (NSUInteger i = 0; i < [_viewControllers count]; i++) {
            [items addObject:[[_viewControllers objectAtIndex:i]
                                 navigationItem]];
        }
        [_navigationBar setItems:items animated:NO];
    }
    IOSGuestDrainPending();
    [self gu_syncHierarchy];
}

- (UIViewController *)topViewController {
    return [_viewControllers lastObject];
}

- (UIViewController *)visibleViewController {
    return [self topViewController];
}

- (void)pushViewController:(UIViewController *)viewController
                  animated:(BOOL)animated {
    if (!viewController || [_viewControllers containsObject:viewController]) {
        return;
    }
    [_viewControllers addObject:viewController];
    gu_container_attach(self, viewController);
    IOSGuestNavPush(self, viewController, animated ? 1 : 0);
    if (_navigationBar) {
        [_navigationBar pushNavigationItem:[viewController navigationItem]
                                  animated:animated];
    }
    IOSGuestDrainPending();
    [self gu_syncHierarchy];
}

- (UIViewController *)popViewControllerAnimated:(BOOL)animated {
    if ([_viewControllers count] <= 1) {
        return nil;
    }
    UIViewController *popped = [_viewControllers lastObject];
    [_viewControllers removeLastObject];
    IOSGuestNavPop(self, animated ? 1 : 0);
    if (_navigationBar) {
        [_navigationBar popNavigationItemAnimated:animated];
    }
    IOSGuestDrainPending();
    gu_container_detach(self, popped);
    [self gu_syncHierarchy];
    return popped;
}

- (NSArray *)popToRootViewControllerAnimated:(BOOL)animated {
    if ([_viewControllers count] <= 1) {
        return nil;
    }
    NSMutableArray *popped = [NSMutableArray array];
    while ([_viewControllers count] > 1) {
        [popped addObject:[_viewControllers lastObject]];
        [_viewControllers removeLastObject];
    }
    IOSGuestNavPopToRoot(self, animated ? 1 : 0);
    if (_navigationBar) {
        [_navigationBar setItems:[NSArray arrayWithObject:
            [[_viewControllers lastObject] navigationItem]] animated:NO];
    }
    IOSGuestDrainPending();
    for (NSUInteger i = 0; i < [popped count]; i++) {
        gu_container_detach(self, [popped objectAtIndex:i]);
    }
    [self gu_syncHierarchy];
    return popped;
}

- (NSArray *)popToViewController:(UIViewController *)viewController
                        animated:(BOOL)animated {
    NSUInteger index = [_viewControllers indexOfObject:viewController];
    if (index == (NSUInteger)-1 ||
        index == [_viewControllers count] - 1) {
        return nil;
    }
    NSMutableArray *popped = [NSMutableArray array];
    while ([_viewControllers count] > index + 1) {
        [popped addObject:[_viewControllers lastObject]];
        [_viewControllers removeLastObject];
    }
    IOSGuestNavPopTo(self, viewController, animated ? 1 : 0);
    if (_navigationBar) {
        NSMutableArray *items = [NSMutableArray array];
        for (NSUInteger i = 0; i < [_viewControllers count]; i++) {
            [items addObject:[[_viewControllers objectAtIndex:i]
                                 navigationItem]];
        }
        [_navigationBar setItems:items animated:NO];
    }
    IOSGuestDrainPending();
    for (NSUInteger i = 0; i < [popped count]; i++) {
        gu_container_detach(self, [popped objectAtIndex:i]);
    }
    [self gu_syncHierarchy];
    return popped;
}

- (UINavigationBar *)navigationBar {
    if (!_navigationBar) {
        [self view];
    }
    return _navigationBar;
}

- (UIToolbar *)toolbar {
    if (!_toolbar) {
        [self view];
    }
    return _toolbar;
}

- (id)delegate {
    return _delegate;
}

- (void)setDelegate:(id)delegate {
    _delegate = delegate;
}

- (BOOL)isNavigationBarHidden {
    return _navigationBarHidden;
}

- (void)setNavigationBarHidden:(BOOL)hidden {
    [self setNavigationBarHidden:hidden animated:NO];
}

- (void)setNavigationBarHidden:(BOOL)hidden animated:(BOOL)animated {
    _navigationBarHidden = hidden;
    IOSGuestNavSetBarHidden(self, hidden ? 1 : 0, animated ? 1 : 0);
    IOSGuestDrainPending();
    [self gu_syncHierarchy];
}

- (BOOL)isToolbarHidden {
    return _toolbarHidden;
}

- (void)setToolbarHidden:(BOOL)hidden {
    [self setToolbarHidden:hidden animated:NO];
}

- (void)setToolbarHidden:(BOOL)hidden animated:(BOOL)animated {
    _toolbarHidden = hidden;
    IOSGuestNavSetToolbarHidden(self, hidden ? 1 : 0, animated ? 1 : 0);
    IOSGuestDrainPending();
    [self gu_syncHierarchy];
}

- (BOOL)hidesBarsOnSwipe {
    return _hidesBarsOnSwipe;
}

- (void)setHidesBarsOnSwipe:(BOOL)hides {
    _hidesBarsOnSwipe = hides;
}

- (BOOL)hidesBarsOnTap {
    return _hidesBarsOnTap;
}

- (void)setHidesBarsOnTap:(BOOL)hides {
    _hidesBarsOnTap = hides;
}

- (BOOL)hidesBarsWhenKeyboardAppears {
    return _hidesBarsWhenKeyboardAppears;
}

- (void)setHidesBarsWhenKeyboardAppears:(BOOL)hides {
    _hidesBarsWhenKeyboardAppears = hides;
}

- (BOOL)hidesBarsWhenVerticallyCompact {
    return _hidesBarsWhenVerticallyCompact;
}

- (void)setHidesBarsWhenVerticallyCompact:(BOOL)hides {
    _hidesBarsWhenVerticallyCompact = hides;
}

- (UIGestureRecognizer *)interactivePopGestureRecognizer {
    return nil;
}

- (NSInteger)preferredStatusBarStyle {
    UIViewController *top = [self topViewController];
    return top ? [top preferredStatusBarStyle] : [super preferredStatusBarStyle];
}

- (BOOL)prefersStatusBarHidden {
    UIViewController *top = [self topViewController];
    return top ? [top prefersStatusBarHidden] : [super prefersStatusBarHidden];
}

- (BOOL)shouldAutorotate {
    UIViewController *top = [self topViewController];
    return top ? [top shouldAutorotate] : [super shouldAutorotate];
}

- (NSUInteger)supportedInterfaceOrientations {
    UIViewController *top = [self topViewController];
    return top ? [top supportedInterfaceOrientations]
               : [super supportedInterfaceOrientations];
}

@end

@implementation UITabBarController

- (id)init {
    self = [super init];
    if (!self) {
        return nil;
    }
    _viewControllers = [NSMutableArray array];
    _selectedIndex = 0;
    _guSuppressAppearanceForward = YES;
    return self;
}

- (void)loadView {
    UIView *view = [[UIView alloc]
        initWithFrame:[[UIScreen mainScreen] bounds]];
    [view setBackgroundColor:[UIColor whiteColor]];
    [self setView:view];
    CGRect bounds = [view bounds];
    _tabBar = [[UITabBar alloc]
        initWithFrame:CGRectMake(0, bounds.size.height - 49,
                                 bounds.size.width, 49)];
    IOSGuestTabLinkBar(self, _tabBar);
    [view addSubview:_tabBar];
    [self gu_syncTabBarItems];
    [self gu_syncHierarchy];
}

- (void)gu_syncTabBarItems {
    if (!_tabBar) {
        return;
    }
    NSMutableArray *items = [NSMutableArray array];
    for (NSUInteger i = 0; i < [_viewControllers count]; i++) {
        [items addObject:[[_viewControllers objectAtIndex:i] tabBarItem]];
    }
    [_tabBar setItems:items animated:NO];
    if (_selectedIndex >= 0 &&
        (NSUInteger)_selectedIndex < [items count]) {
        _tabBar->_selectedItem = [items objectAtIndex:(NSUInteger)_selectedIndex];
    }
}

- (void)gu_syncHierarchy {
    UIView *view = [self viewIfLoaded];
    if (!view) {
        return;
    }
    UIViewController *selected = [self selectedViewController];
    for (NSUInteger i = 0; i < [_viewControllers count]; i++) {
        UIViewController *child = [_viewControllers objectAtIndex:i];
        if (child != selected) {
            [[child viewIfLoaded] removeFromSuperview];
        }
    }
    UIView *selectedView = [selected viewIfLoaded];
    if (selectedView) {
        if (_tabBar) {
            [view insertSubview:selectedView belowSubview:_tabBar];
        } else {
            [view insertSubview:selectedView atIndex:0];
        }
        gu_sync_view_frame(selectedView);
    }
}

- (NSArray *)viewControllers {
    return [NSArray arrayWithArray:_viewControllers];
}

- (void)setViewControllers:(NSArray *)viewControllers {
    [self setViewControllers:viewControllers animated:NO];
}

- (void)setViewControllers:(NSArray *)viewControllers animated:(BOOL)animated {
    NSArray *old = _viewControllers;
    _viewControllers = [NSMutableArray arrayWithArray:viewControllers];
    for (NSUInteger i = 0; i < [old count]; i++) {
        UIViewController *child = [old objectAtIndex:i];
        if (![_viewControllers containsObject:child]) {
            gu_container_detach(self, child);
        }
    }
    for (NSUInteger i = 0; i < [_viewControllers count]; i++) {
        gu_container_attach(self, [_viewControllers objectAtIndex:i]);
    }
    if (_selectedIndex >= (NSInteger)[_viewControllers count]) {
        _selectedIndex = [_viewControllers count] > 0
            ? (NSInteger)[_viewControllers count] - 1
            : 0;
    }
    NSUInteger count = [_viewControllers count];
    id buffer[128];
    if (count > 128) {
        count = 128;
    }
    for (NSUInteger i = 0; i < count; i++) {
        buffer[i] = [_viewControllers objectAtIndex:i];
    }
    IOSGuestTabSetControllers(self, buffer, (NSInteger)count,
                              animated ? 1 : 0);
    [self gu_syncTabBarItems];
    IOSGuestDrainPending();
    [self gu_syncHierarchy];
}

- (NSUInteger)selectedIndex {
    return (NSUInteger)_selectedIndex;
}

- (void)setSelectedIndex:(NSUInteger)index {
    if (index >= [_viewControllers count]) {
        return;
    }
    if ((NSInteger)index == _selectedIndex) {
        // Re-tapping the selected tab pops its navigation
        // stack to the root.
        UIViewController *selected = [self selectedViewController];
        if ([selected isKindOfClass:[UINavigationController class]]) {
            [(UINavigationController *)selected
                popToRootViewControllerAnimated:YES];
        }
        return;
    }
    UIViewController *candidate = [_viewControllers objectAtIndex:index];
    if (_delegate &&
        [_delegate respondsToSelector:
            @selector(tabBarController:shouldSelectViewController:)]) {
        if (![_delegate tabBarController:self
                shouldSelectViewController:candidate]) {
            return;
        }
    }
    _selectedIndex = (NSInteger)index;
    IOSGuestTabSelect(self, (NSInteger)index);
    [self gu_syncTabBarItems];
    IOSGuestDrainPending();
    [self gu_syncHierarchy];
}

- (UIViewController *)selectedViewController {
    if (_selectedIndex < 0 ||
        (NSUInteger)_selectedIndex >= [_viewControllers count]) {
        return nil;
    }
    return [_viewControllers objectAtIndex:(NSUInteger)_selectedIndex];
}

- (void)setSelectedViewController:(UIViewController *)viewController {
    NSUInteger index = [_viewControllers indexOfObject:viewController];
    if (index != (NSUInteger)-1) {
        [self setSelectedIndex:index];
    }
}

- (UITabBar *)tabBar {
    if (!_tabBar) {
        [self view];
    }
    return _tabBar;
}

- (id)delegate {
    return _delegate;
}

- (void)setDelegate:(id)delegate {
    _delegate = delegate;
}

- (NSArray *)customizableViewControllers {
    return _customizableViewControllers;
}

- (void)setCustomizableViewControllers:(NSArray *)viewControllers {
    _customizableViewControllers = viewControllers;
}

- (UINavigationController *)moreNavigationController {
    return nil;
}

- (NSInteger)preferredStatusBarStyle {
    UIViewController *selected = [self selectedViewController];
    return selected ? [selected preferredStatusBarStyle]
                    : [super preferredStatusBarStyle];
}

- (BOOL)prefersStatusBarHidden {
    UIViewController *selected = [self selectedViewController];
    return selected ? [selected prefersStatusBarHidden]
                    : [super prefersStatusBarHidden];
}

- (BOOL)shouldAutorotate {
    UIViewController *selected = [self selectedViewController];
    return selected ? [selected shouldAutorotate] : [super shouldAutorotate];
}

- (NSUInteger)supportedInterfaceOrientations {
    UIViewController *selected = [self selectedViewController];
    return selected ? [selected supportedInterfaceOrientations]
                    : [super supportedInterfaceOrientations];
}

@end

// --- UITableViewCell -------------------------------------------

@implementation UITableViewCell

- (void)gu_commonInit {
    _selectionStyle = UITableViewCellSelectionStyleDefault;
    _indentationWidth = 10;
    _separatorInset = UIEdgeInsetsMake(0, 16, 0, 0);
    _contentView = [[UIView alloc] initWithFrame:[self bounds]];
    [_contentView setBackgroundColor:[UIColor clearColor]];
    [self addSubview:_contentView];
    _separatorView = [[UIView alloc] initWithFrame:CGRectMake(0, 0, 0, 0)];
    [_separatorView setBackgroundColor:
        [UIColor colorWithRed:0.78 green:0.78 blue:0.80 alpha:1]];
    [_separatorView setUserInteractionEnabled:NO];
    [self addSubview:_separatorView];
    [super setBackgroundColor:[UIColor whiteColor]];
}

- (id)initWithStyle:(UITableViewCellStyle)style
    reuseIdentifier:(NSString *)reuseIdentifier {
    self = [super initWithFrame:CGRectMake(0, 0, 320, 44)];
    if (!self) {
        return nil;
    }
    _style = style;
    _reuseIdentifier = reuseIdentifier;
    [self gu_commonInit];
    return self;
}

- (id)initWithFrame:(CGRect)frame {
    self = [super initWithFrame:frame];
    if (!self) {
        return nil;
    }
    _style = UITableViewCellStyleDefault;
    [self gu_commonInit];
    return self;
}

- (NSString *)reuseIdentifier {
    return _reuseIdentifier;
}

- (UIView *)contentView {
    return _contentView;
}

- (UILabel *)textLabel {
    if (!_textLabel) {
        _textLabel = [[UILabel alloc] initWithFrame:CGRectMake(0, 0, 0, 0)];
        [_textLabel setFont:[UIFont systemFontOfSize:17]];
        [_textLabel setTextColor:[UIColor blackColor]];
        [_contentView addSubview:_textLabel];
    }
    return _textLabel;
}

- (UILabel *)detailTextLabel {
    if (_style == UITableViewCellStyleDefault) {
        return nil;
    }
    if (!_detailTextLabel) {
        _detailTextLabel = [[UILabel alloc] initWithFrame:CGRectMake(0, 0, 0, 0)];
        [_detailTextLabel setFont:[UIFont systemFontOfSize:12]];
        [_detailTextLabel setTextColor:[UIColor grayColor]];
        [_contentView addSubview:_detailTextLabel];
    }
    return _detailTextLabel;
}

- (UIImageView *)imageView {
    if (!_imageView) {
        _imageView = [[UIImageView alloc] initWithFrame:CGRectMake(0, 0, 0, 0)];
        [_contentView addSubview:_imageView];
    }
    return _imageView;
}

- (UIView *)backgroundView {
    return _backgroundView;
}

- (void)setBackgroundView:(UIView *)view {
    [_backgroundView removeFromSuperview];
    _backgroundView = view;
    if (view) {
        [view setFrame:[self bounds]];
        [self insertSubview:view atIndex:0];
    }
}

- (UIView *)selectedBackgroundView {
    return _selectedBackgroundView;
}

- (void)setSelectedBackgroundView:(UIView *)view {
    [_selectedBackgroundView removeFromSuperview];
    _selectedBackgroundView = view;
    if (view) {
        [view setFrame:[self bounds]];
        [view setHidden:!(_selected || _highlighted)];
        [self insertSubview:view atIndex:0];
    }
}

- (UIView *)accessoryView {
    return _accessoryView;
}

- (void)setAccessoryView:(UIView *)view {
    [_accessoryView removeFromSuperview];
    _accessoryView = view;
    if (view) {
        [self addSubview:view];
    }
    [self setNeedsLayout];
}

- (UITableViewCellAccessoryType)accessoryType {
    return (UITableViewCellAccessoryType)_accessoryType;
}

- (void)setAccessoryType:(UITableViewCellAccessoryType)type {
    _accessoryType = type;
    if (!_accessoryLabel) {
        _accessoryLabel = [[UILabel alloc] initWithFrame:CGRectMake(0, 0, 0, 0)];
        [_accessoryLabel setTextAlignment:NSTextAlignmentCenter];
        [_accessoryLabel setUserInteractionEnabled:NO];
        [self addSubview:_accessoryLabel];
    }
    switch (type) {
    case UITableViewCellAccessoryDisclosureIndicator:
        [_accessoryLabel setText:@"›"];
        [_accessoryLabel setFont:[UIFont systemFontOfSize:22]];
        [_accessoryLabel setTextColor:
            [UIColor colorWithRed:0.78 green:0.78 blue:0.80 alpha:1]];
        [_accessoryLabel setHidden:NO];
        break;
    case UITableViewCellAccessoryCheckmark:
        [_accessoryLabel setText:@"✓"];
        [_accessoryLabel setFont:[UIFont boldSystemFontOfSize:17]];
        [_accessoryLabel setTextColor:[UIColor systemBlueColor]];
        [_accessoryLabel setHidden:NO];
        break;
    case UITableViewCellAccessoryDetailButton:
    case UITableViewCellAccessoryDetailDisclosureButton:
        [_accessoryLabel setText:@"i"];
        [_accessoryLabel setFont:[UIFont boldSystemFontOfSize:15]];
        [_accessoryLabel setTextColor:[UIColor systemBlueColor]];
        [_accessoryLabel setHidden:NO];
        break;
    default:
        [_accessoryLabel setHidden:YES];
        break;
    }
    [self setNeedsLayout];
}

- (UITableViewCellSelectionStyle)selectionStyle {
    return (UITableViewCellSelectionStyle)_selectionStyle;
}

- (void)setSelectionStyle:(UITableViewCellSelectionStyle)style {
    _selectionStyle = style;
}

- (void)setBackgroundColor:(UIColor *)color {
    _guAppBackgroundColor = color;
    if (!_selected && !_highlighted) {
        [super setBackgroundColor:color];
    }
}

- (void)gu_updateSelectionVisual {
    BOOL active = (_selected || _highlighted) &&
                  _selectionStyle != UITableViewCellSelectionStyleNone;
    if (_selectedBackgroundView) {
        [_selectedBackgroundView setHidden:!active];
        return;
    }
    if (active) {
        [super setBackgroundColor:
            [UIColor colorWithRed:0.85 green:0.85 blue:0.87 alpha:1]];
    } else {
        [super setBackgroundColor:
            _guAppBackgroundColor ? _guAppBackgroundColor
                                  : [UIColor whiteColor]];
    }
}

- (BOOL)isSelected {
    return _selected;
}

- (void)setSelected:(BOOL)selected {
    [self setSelected:selected animated:NO];
}

- (void)setSelected:(BOOL)selected animated:(BOOL)animated {
    _selected = selected;
    [self gu_updateSelectionVisual];
}

- (BOOL)isHighlighted {
    return _highlighted;
}

- (void)setHighlighted:(BOOL)highlighted {
    [self setHighlighted:highlighted animated:NO];
}

- (void)setHighlighted:(BOOL)highlighted animated:(BOOL)animated {
    _highlighted = highlighted;
    [self gu_updateSelectionVisual];
}

- (BOOL)isEditing {
    return _editing;
}

- (void)setEditing:(BOOL)editing animated:(BOOL)animated {
    _editing = editing;
    [self setNeedsLayout];
}

- (BOOL)showingDeleteConfirmation {
    return _showingDeleteConfirmation;
}

- (NSInteger)indentationLevel {
    return _indentationLevel;
}

- (void)setIndentationLevel:(NSInteger)level {
    _indentationLevel = level;
    [self setNeedsLayout];
}

- (CGFloat)indentationWidth {
    return _indentationWidth;
}

- (void)setIndentationWidth:(CGFloat)width {
    _indentationWidth = width;
}

- (UIEdgeInsets)separatorInset {
    return _separatorInset;
}

- (void)setSeparatorInset:(UIEdgeInsets)inset {
    _separatorInset = inset;
    [self setNeedsLayout];
}

- (void)prepareForReuse {
    _selected = NO;
    _highlighted = NO;
    _editing = NO;
    if (_textLabel) {
        [_textLabel setText:nil];
    }
    if (_detailTextLabel) {
        [_detailTextLabel setText:nil];
    }
    if (_imageView) {
        [_imageView setImage:nil];
    }
    [self gu_updateSelectionVisual];
}

- (void)gu_setSeparatorVisible:(BOOL)visible color:(UIColor *)color {
    [_separatorView setHidden:!visible];
    if (color) {
        [_separatorView setBackgroundColor:color];
    }
}

- (void)layoutSubviews {
    [super layoutSubviews];
    CGRect bounds = [self bounds];
    CGFloat width = bounds.size.width;
    CGFloat height = bounds.size.height;
    [_backgroundView setFrame:bounds];
    [_selectedBackgroundView setFrame:bounds];
    CGFloat accessoryReserve = 0;
    if (_accessoryView) {
        CGRect accessoryFrame = [_accessoryView frame];
        accessoryReserve = accessoryFrame.size.width + 16;
        [_accessoryView setFrame:CGRectMake(
            width - accessoryFrame.size.width - 16,
            (height - accessoryFrame.size.height) / 2,
            accessoryFrame.size.width, accessoryFrame.size.height)];
    } else if (_accessoryType != UITableViewCellAccessoryNone) {
        accessoryReserve = 34;
        [_accessoryLabel setFrame:CGRectMake(width - 34, 0, 26, height)];
    }
    CGFloat contentX = _editing ? 40 : 0;
    CGFloat contentWidth = width - contentX - accessoryReserve;
    if (contentWidth < 0) {
        contentWidth = 0;
    }
    [_contentView setFrame:CGRectMake(contentX, 0, contentWidth, height)];
    CGFloat textX = 16 + _indentationLevel * _indentationWidth;
    if (_imageView && [_imageView image]) {
        CGFloat imageSize = height - 12;
        if (imageSize > 44) {
            imageSize = 44;
        }
        if (imageSize < 0) {
            imageSize = 0;
        }
        [_imageView setFrame:CGRectMake(16, (height - imageSize) / 2,
                                        imageSize, imageSize)];
        textX = 16 + imageSize + 8;
    } else if (_imageView) {
        [_imageView setFrame:CGRectMake(0, 0, 0, 0)];
    }
    CGFloat textWidth = contentWidth - textX - 8;
    if (textWidth < 0) {
        textWidth = 0;
    }
    if (_style == UITableViewCellStyleSubtitle) {
        [_textLabel setFrame:CGRectMake(textX, 4, textWidth, height / 2)];
        [_detailTextLabel setFrame:CGRectMake(textX, height / 2, textWidth,
                                              height / 2 - 4)];
    } else if (_style == UITableViewCellStyleValue1) {
        CGFloat detailWidth = textWidth * 0.4;
        [_textLabel setFrame:CGRectMake(textX, 0, textWidth - detailWidth,
                                        height)];
        [_detailTextLabel setTextAlignment:NSTextAlignmentRight];
        [_detailTextLabel setFrame:CGRectMake(textX + textWidth - detailWidth,
                                              0, detailWidth, height)];
    } else if (_style == UITableViewCellStyleValue2) {
        [_textLabel setTextAlignment:NSTextAlignmentRight];
        [_textLabel setFrame:CGRectMake(8, 0, 90, height)];
        [_detailTextLabel setFrame:CGRectMake(106, 0, contentWidth - 114,
                                              height)];
    } else {
        [_textLabel setFrame:CGRectMake(textX, 0, textWidth, height)];
    }
    [_separatorView setFrame:CGRectMake(_separatorInset.left, height - 1,
                                        width - _separatorInset.left -
                                            _separatorInset.right,
                                        1)];
}

@end

// --- UITableView -----------------------------------------------

@implementation UITableView

- (void)gu_commonInit {
    _rowHeight = -1;
    _estimatedRowHeight = 0;
    _sectionHeaderHeight = -1;
    _sectionFooterHeight = -1;
    _estimatedSectionHeaderHeight = 0;
    _estimatedSectionFooterHeight = 0;
    _separatorStyle = UITableViewCellSeparatorStyleSingleLine;
    _separatorInset = UIEdgeInsetsMake(0, 16, 0, 0);
    _allowsSelection = YES;
    _allowsSelectionDuringEditing = NO;
    _cellClasses = [NSMutableDictionary dictionary];
    _reusePools = [NSMutableDictionary dictionary];
    _visibleCells = [NSMutableArray array];
    _visibleIndexPaths = [NSMutableArray array];
    _sectionCounts = [NSMutableArray array];
    _sectionHeaderViews = [NSMutableArray array];
    _sectionFooterViews = [NSMutableArray array];
    _sectionHeaderHeights = [NSMutableArray array];
    _sectionFooterHeights = [NSMutableArray array];
    _rowHeights = [NSMutableArray array];
    _selectedIndexPaths = [NSMutableArray array];
    _sectionOffsets = [NSMutableArray array];
    [self setBackgroundColor:[UIColor whiteColor]];
}

- (id)initWithFrame:(CGRect)frame style:(UITableViewStyle)style {
    self = [super initWithFrame:frame];
    if (!self) {
        return nil;
    }
    _style = style;
    [self gu_commonInit];
    return self;
}

- (id)initWithFrame:(CGRect)frame {
    return [self initWithFrame:frame style:UITableViewStylePlain];
}

- (UITableViewStyle)style {
    return (UITableViewStyle)_style;
}

- (id)dataSource {
    return _dataSource;
}

- (void)setDataSource:(id)dataSource {
    _dataSource = dataSource;
    // Real UIKit defers the first query to the layout pass;
    // apps register cell classes after setting the data
    // source and rely on that ordering.
    _needsReload = YES;
    [self setNeedsLayout];
}

- (CGFloat)rowHeight {
    return _rowHeight;
}

- (void)setRowHeight:(CGFloat)height {
    _rowHeight = height;
    [self setNeedsLayout];
    _needsReload = YES;
}

- (CGFloat)estimatedRowHeight {
    return _estimatedRowHeight;
}

- (void)setEstimatedRowHeight:(CGFloat)height {
    _estimatedRowHeight = height;
}

- (CGFloat)sectionHeaderHeight {
    return _sectionHeaderHeight;
}

- (void)setSectionHeaderHeight:(CGFloat)height {
    _sectionHeaderHeight = height;
    _needsReload = YES;
}

- (CGFloat)sectionFooterHeight {
    return _sectionFooterHeight;
}

- (void)setSectionFooterHeight:(CGFloat)height {
    _sectionFooterHeight = height;
    _needsReload = YES;
}

- (CGFloat)estimatedSectionHeaderHeight {
    return _estimatedSectionHeaderHeight;
}

- (void)setEstimatedSectionHeaderHeight:(CGFloat)height {
    _estimatedSectionHeaderHeight = height;
}

- (CGFloat)estimatedSectionFooterHeight {
    return _estimatedSectionFooterHeight;
}

- (void)setEstimatedSectionFooterHeight:(CGFloat)height {
    _estimatedSectionFooterHeight = height;
}

- (UITableViewCellSeparatorStyle)separatorStyle {
    return (UITableViewCellSeparatorStyle)_separatorStyle;
}

- (void)setSeparatorStyle:(UITableViewCellSeparatorStyle)style {
    _separatorStyle = style;
    _needsReload = YES;
}

- (UIColor *)separatorColor {
    return _separatorColor;
}

- (void)setSeparatorColor:(UIColor *)color {
    _separatorColor = color;
    _needsReload = YES;
}

- (UIEdgeInsets)separatorInset {
    return _separatorInset;
}

- (void)setSeparatorInset:(UIEdgeInsets)inset {
    _separatorInset = inset;
    _needsReload = YES;
}

- (UIView *)tableHeaderView {
    return _tableHeaderView;
}

- (void)setTableHeaderView:(UIView *)view {
    [_tableHeaderView removeFromSuperview];
    _tableHeaderView = view;
    if (view) {
        [self addSubview:view];
    }
    _needsReload = YES;
    [self setNeedsLayout];
}

- (UIView *)tableFooterView {
    return _tableFooterView;
}

- (void)setTableFooterView:(UIView *)view {
    [_tableFooterView removeFromSuperview];
    _tableFooterView = view;
    if (view) {
        [self addSubview:view];
    }
    _needsReload = YES;
    [self setNeedsLayout];
}

- (UIView *)backgroundView {
    return _backgroundView;
}

- (void)setBackgroundView:(UIView *)view {
    [_backgroundView removeFromSuperview];
    _backgroundView = view;
    if (view) {
        [self insertSubview:view atIndex:0];
    }
}

- (BOOL)allowsSelection {
    return _allowsSelection;
}

- (void)setAllowsSelection:(BOOL)allows {
    _allowsSelection = allows;
}

- (BOOL)allowsMultipleSelection {
    return _allowsMultipleSelection;
}

- (void)setAllowsMultipleSelection:(BOOL)allows {
    _allowsMultipleSelection = allows;
}

- (BOOL)allowsSelectionDuringEditing {
    return _allowsSelectionDuringEditing;
}

- (void)setAllowsSelectionDuringEditing:(BOOL)allows {
    _allowsSelectionDuringEditing = allows;
}

- (BOOL)allowsMultipleSelectionDuringEditing {
    return _allowsMultipleSelectionDuringEditing;
}

- (void)setAllowsMultipleSelectionDuringEditing:(BOOL)allows {
    _allowsMultipleSelectionDuringEditing = allows;
}

- (BOOL)isEditing {
    return _editing;
}

- (void)setEditing:(BOOL)editing animated:(BOOL)animated {
    _editing = editing;
    for (NSUInteger i = 0; i < [_visibleCells count]; i++) {
        [[_visibleCells objectAtIndex:i] setEditing:editing animated:animated];
    }
}

- (BOOL)remembersLastFocusedIndexPath {
    return _remembersLastFocusedIndexPath;
}

- (void)setRemembersLastFocusedIndexPath:(BOOL)remembers {
    _remembersLastFocusedIndexPath = remembers;
}

- (void)registerClass:(Class)cellClass
    forCellReuseIdentifier:(NSString *)identifier {
    if (cellClass && identifier) {
        [_cellClasses setObject:(id)cellClass forKey:identifier];
    }
}

- (void)registerNib:(id)nib forCellReuseIdentifier:(NSString *)identifier {
    // Nib loading arrives with a later slice; registration
    // still records the identifier so dequeue falls back to
    // a default cell.
    if (identifier) {
        [_cellClasses setObject:(id)[UITableViewCell class] forKey:identifier];
    }
}

- (UITableViewCell *)gu_pooledCell:(NSString *)identifier {
    NSMutableArray *pool = [_reusePools objectForKey:identifier];
    if (pool && [pool count] > 0) {
        UITableViewCell *cell = [pool lastObject];
        [pool removeLastObject];
        [cell prepareForReuse];
        return cell;
    }
    return nil;
}

- (UITableViewCell *)dequeueReusableCellWithIdentifier:(NSString *)identifier {
    return [self gu_pooledCell:identifier];
}

- (UITableViewCell *)dequeueReusableCellWithIdentifier:(NSString *)identifier
                                          forIndexPath:(NSIndexPath *)indexPath {
    UITableViewCell *cell = [self gu_pooledCell:identifier];
    if (cell) {
        return cell;
    }
    Class cellClass = (Class)[_cellClasses objectForKey:identifier];
    if (!cellClass) {
        cellClass = [UITableViewCell class];
    }
    return [[cellClass alloc] initWithStyle:UITableViewCellStyleDefault
                            reuseIdentifier:identifier];
}

- (void)gu_recycleCell:(UITableViewCell *)cell {
    if (cell->_guRegistered) {
        IOSGuestTableCellUnregister(cell);
        cell->_guRegistered = NO;
    }
    [cell removeFromSuperview];
    NSString *identifier = [cell reuseIdentifier];
    if (identifier) {
        NSMutableArray *pool = [_reusePools objectForKey:identifier];
        if (!pool) {
            pool = [NSMutableArray array];
            [_reusePools setObject:pool forKey:identifier];
        }
        [pool addObject:cell];
    }
}

- (UIView *)gu_titleView:(NSString *)title header:(BOOL)header {
    UIView *view = [[UIView alloc] initWithFrame:CGRectMake(0, 0, 0, 0)];
    if (header) {
        [view setBackgroundColor:
            [UIColor colorWithRed:0.949 green:0.949 blue:0.969 alpha:1]];
    }
    UILabel *label = [[UILabel alloc] initWithFrame:CGRectMake(0, 0, 0, 0)];
    [label setText:header ? [title uppercaseString] : title];
    [label setFont:header ? [UIFont boldSystemFontOfSize:13]
                          : [UIFont systemFontOfSize:12]];
    [label setTextColor:
        [UIColor colorWithRed:0.42 green:0.42 blue:0.45 alpha:1]];
    [view addSubview:label];
    return view;
}

- (CGFloat)gu_rowHeightForIndexPath:(NSIndexPath *)indexPath {
    id delegate = [self delegate];
    if (delegate &&
        [delegate respondsToSelector:
            @selector(tableView:heightForRowAtIndexPath:)]) {
        return [delegate tableView:self heightForRowAtIndexPath:indexPath];
    }
    if (_rowHeight >= 0) {
        return _rowHeight;
    }
    return _estimatedRowHeight > 0 ? _estimatedRowHeight : 44;
}

- (void)gu_relayout {
    _needsReload = NO;
    for (NSUInteger i = 0; i < [_visibleCells count]; i++) {
        [self gu_recycleCell:[_visibleCells objectAtIndex:i]];
    }
    [_visibleCells removeAllObjects];
    [_visibleIndexPaths removeAllObjects];
    for (NSUInteger i = 0; i < [_sectionHeaderViews count]; i++) {
        id view = [_sectionHeaderViews objectAtIndex:i];
        if (view != [NSNull null]) {
            [view removeFromSuperview];
        }
    }
    for (NSUInteger i = 0; i < [_sectionFooterViews count]; i++) {
        id view = [_sectionFooterViews objectAtIndex:i];
        if (view != [NSNull null]) {
            [view removeFromSuperview];
        }
    }
    [_sectionCounts removeAllObjects];
    [_sectionHeaderViews removeAllObjects];
    [_sectionFooterViews removeAllObjects];
    [_sectionHeaderHeights removeAllObjects];
    [_sectionFooterHeights removeAllObjects];
    [_rowHeights removeAllObjects];
    [_sectionOffsets removeAllObjects];
    if (!_dataSource) {
        [self setContentSize:CGSizeMake(_frame.size.width, 0)];
        return;
    }
    CGFloat width = _frame.size.width;
    id delegate = [self delegate];
    NSInteger sections = 1;
    if ([_dataSource respondsToSelector:
            @selector(numberOfSectionsInTableView:)]) {
        sections = [_dataSource numberOfSectionsInTableView:self];
    }
    if (sections < 0) {
        sections = 0;
    }
    CGFloat y = 0;
    if (_tableHeaderView) {
        CGRect headerFrame = [_tableHeaderView frame];
        [_tableHeaderView setFrame:CGRectMake(0, 0, width,
                                              headerFrame.size.height)];
        y += headerFrame.size.height;
    }
    for (NSInteger section = 0; section < sections; section++) {
        [_sectionOffsets addObject:[NSNumber numberWithDouble:y]];
        // Header.
        UIView *headerView = nil;
        CGFloat headerHeight = 0;
        NSString *headerTitle = nil;
        if ([_dataSource respondsToSelector:
                @selector(tableView:titleForHeaderInSection:)]) {
            headerTitle = [_dataSource tableView:self
                         titleForHeaderInSection:section];
        }
        if (delegate &&
            [delegate respondsToSelector:
                @selector(tableView:viewForHeaderInSection:)]) {
            headerView = [delegate tableView:self
                        viewForHeaderInSection:section];
        }
        if (delegate &&
            [delegate respondsToSelector:
                @selector(tableView:heightForHeaderInSection:)]) {
            headerHeight = [delegate tableView:self
                        heightForHeaderInSection:section];
        } else if (_sectionHeaderHeight >= 0) {
            headerHeight = _sectionHeaderHeight;
        } else if (headerView) {
            CGFloat viewHeight = [headerView frame].size.height;
            headerHeight = viewHeight > 0 ? viewHeight : 28;
        } else if (headerTitle) {
            headerHeight = 28;
        }
        if (!headerView && headerTitle) {
            headerView = [self gu_titleView:headerTitle header:YES];
        }
        if (headerView && headerHeight > 0) {
            [headerView setFrame:CGRectMake(0, y, width, headerHeight)];
            for (NSUInteger i = 0; i < [[headerView subviews] count]; i++) {
                UIView *sub = [[headerView subviews] objectAtIndex:i];
                if ([sub isKindOfClass:[UILabel class]]) {
                    [sub setFrame:CGRectMake(16, 0, width - 32, headerHeight)];
                }
            }
            [self addSubview:headerView];
            [_sectionHeaderViews addObject:headerView];
        } else {
            [_sectionHeaderViews addObject:[NSNull null]];
        }
        [_sectionHeaderHeights addObject:
            [NSNumber numberWithDouble:headerHeight]];
        y += headerHeight;
        // Rows.
        NSInteger rows = [_dataSource tableView:self
                             numberOfRowsInSection:section];
        if (rows < 0) {
            rows = 0;
        }
        [_sectionCounts addObject:[NSNumber numberWithInteger:rows]];
        NSMutableArray *heights = [NSMutableArray array];
        for (NSInteger row = 0; row < rows; row++) {
            NSIndexPath *indexPath =
                [NSIndexPath indexPathForRow:row inSection:section];
            CGFloat rowHeight = [self gu_rowHeightForIndexPath:indexPath];
            [heights addObject:[NSNumber numberWithDouble:rowHeight]];
            UITableViewCell *cell = [_dataSource tableView:self
                                       cellForRowAtIndexPath:indexPath];
            if (!cell) {
                cell = [[UITableViewCell alloc]
                    initWithStyle:UITableViewCellStyleDefault
                  reuseIdentifier:nil];
            }
            [cell setFrame:CGRectMake(0, y, width, rowHeight)];
            [cell setSeparatorInset:_separatorInset];
            [cell gu_setSeparatorVisible:
                _separatorStyle != UITableViewCellSeparatorStyleNone
                color:_separatorColor];
            [cell setSelected:[self gu_isSelected:indexPath] animated:NO];
            [self addSubview:cell];
            [cell layoutIfNeeded];
            IOSGuestTableCellRegister(cell, self, section, row);
            cell->_guRegistered = YES;
            [_visibleCells addObject:cell];
            [_visibleIndexPaths addObject:indexPath];
            if (delegate &&
                [delegate respondsToSelector:
                    @selector(tableView:willDisplayCell:forRowAtIndexPath:)]) {
                [delegate tableView:self willDisplayCell:cell
                    forRowAtIndexPath:indexPath];
            }
            y += rowHeight;
        }
        [_rowHeights addObject:heights];
        // Footer.
        UIView *footerView = nil;
        CGFloat footerHeight = 0;
        NSString *footerTitle = nil;
        if ([_dataSource respondsToSelector:
                @selector(tableView:titleForFooterInSection:)]) {
            footerTitle = [_dataSource tableView:self
                         titleForFooterInSection:section];
        }
        if (delegate &&
            [delegate respondsToSelector:
                @selector(tableView:viewForFooterInSection:)]) {
            footerView = [delegate tableView:self
                        viewForFooterInSection:section];
        }
        if (delegate &&
            [delegate respondsToSelector:
                @selector(tableView:heightForFooterInSection:)]) {
            footerHeight = [delegate tableView:self
                        heightForFooterInSection:section];
        } else if (_sectionFooterHeight >= 0) {
            footerHeight = _sectionFooterHeight;
        } else if (footerView) {
            CGFloat viewHeight = [footerView frame].size.height;
            footerHeight = viewHeight > 0 ? viewHeight : 28;
        } else if (footerTitle) {
            footerHeight = 28;
        }
        if (!footerView && footerTitle) {
            footerView = [self gu_titleView:footerTitle header:NO];
        }
        if (footerView && footerHeight > 0) {
            [footerView setFrame:CGRectMake(0, y, width, footerHeight)];
            for (NSUInteger i = 0; i < [[footerView subviews] count]; i++) {
                UIView *sub = [[footerView subviews] objectAtIndex:i];
                if ([sub isKindOfClass:[UILabel class]]) {
                    [sub setFrame:CGRectMake(16, 0, width - 32, footerHeight)];
                }
            }
            [self addSubview:footerView];
            [_sectionFooterViews addObject:footerView];
        } else {
            [_sectionFooterViews addObject:[NSNull null]];
        }
        [_sectionFooterHeights addObject:
            [NSNumber numberWithDouble:footerHeight]];
        y += footerHeight;
    }
    if (_tableFooterView) {
        CGRect footerFrame = [_tableFooterView frame];
        [_tableFooterView setFrame:CGRectMake(0, y, width,
                                              footerFrame.size.height)];
        y += footerFrame.size.height;
    }
    [self setContentSize:CGSizeMake(width, y)];
}

- (void)reloadData {
    [self gu_relayout];
}

- (void)layoutSubviews {
    [super layoutSubviews];
    if (_needsReload) {
        [self gu_relayout];
    }
    if (_backgroundView) {
        [_backgroundView setFrame:[self bounds]];
    }
}

- (void)setFrame:(CGRect)frame {
    CGFloat oldWidth = _frame.size.width;
    [super setFrame:frame];
    if (frame.size.width != oldWidth && _dataSource) {
        [self gu_relayout];
    }
}

- (NSInteger)numberOfSections {
    return (NSInteger)[_sectionCounts count];
}

- (NSInteger)numberOfRowsInSection:(NSInteger)section {
    if (section < 0 || (NSUInteger)section >= [_sectionCounts count]) {
        return 0;
    }
    return [[_sectionCounts objectAtIndex:(NSUInteger)section] integerValue];
}

- (CGRect)rectForSection:(NSInteger)section {
    if (section < 0 || (NSUInteger)section >= [_sectionOffsets count]) {
        return CGRectMake(0, 0, 0, 0);
    }
    CGFloat y = [[_sectionOffsets objectAtIndex:(NSUInteger)section]
        doubleValue];
    CGFloat height = [[_sectionHeaderHeights
        objectAtIndex:(NSUInteger)section] doubleValue];
    NSArray *heights = [_rowHeights objectAtIndex:(NSUInteger)section];
    for (NSUInteger i = 0; i < [heights count]; i++) {
        height += [[heights objectAtIndex:i] doubleValue];
    }
    height += [[_sectionFooterHeights objectAtIndex:(NSUInteger)section]
        doubleValue];
    return CGRectMake(0, y, _frame.size.width, height);
}

- (CGRect)rectForHeaderInSection:(NSInteger)section {
    CGRect sectionRect = [self rectForSection:section];
    CGFloat height = section >= 0 &&
            (NSUInteger)section < [_sectionHeaderHeights count]
        ? [[_sectionHeaderHeights objectAtIndex:(NSUInteger)section]
              doubleValue]
        : 0;
    return CGRectMake(0, sectionRect.origin.y, _frame.size.width, height);
}

- (CGRect)rectForFooterInSection:(NSInteger)section {
    CGRect sectionRect = [self rectForSection:section];
    CGFloat height = section >= 0 &&
            (NSUInteger)section < [_sectionFooterHeights count]
        ? [[_sectionFooterHeights objectAtIndex:(NSUInteger)section]
              doubleValue]
        : 0;
    return CGRectMake(0, sectionRect.origin.y + sectionRect.size.height - height,
                      _frame.size.width, height);
}

- (CGRect)rectForRowAtIndexPath:(NSIndexPath *)indexPath {
    NSInteger section = [indexPath section];
    NSInteger row = [indexPath row];
    if (section < 0 || (NSUInteger)section >= [_sectionOffsets count]) {
        return CGRectMake(0, 0, 0, 0);
    }
    CGFloat y = [[_sectionOffsets objectAtIndex:(NSUInteger)section]
        doubleValue] +
        [[_sectionHeaderHeights objectAtIndex:(NSUInteger)section]
            doubleValue];
    NSArray *heights = [_rowHeights objectAtIndex:(NSUInteger)section];
    CGFloat height = 0;
    for (NSInteger i = 0; i < row && i < (NSInteger)[heights count]; i++) {
        y += [[heights objectAtIndex:(NSUInteger)i] doubleValue];
    }
    if (row >= 0 && row < (NSInteger)[heights count]) {
        height = [[heights objectAtIndex:(NSUInteger)row] doubleValue];
    }
    return CGRectMake(0, y, _frame.size.width, height);
}

- (NSIndexPath *)indexPathForRowAtPoint:(CGPoint)point {
    for (NSUInteger i = 0; i < [_visibleIndexPaths count]; i++) {
        NSIndexPath *indexPath = [_visibleIndexPaths objectAtIndex:i];
        CGRect rect = [self rectForRowAtIndexPath:indexPath];
        if (point.y >= rect.origin.y &&
            point.y < rect.origin.y + rect.size.height) {
            return indexPath;
        }
    }
    return nil;
}

- (NSIndexPath *)indexPathForCell:(UITableViewCell *)cell {
    NSUInteger index = [_visibleCells indexOfObject:cell];
    if (index == (NSUInteger)-1) {
        return nil;
    }
    return [_visibleIndexPaths objectAtIndex:index];
}

- (NSArray *)indexPathsForRowsInRect:(CGRect)rect {
    NSMutableArray *result = [NSMutableArray array];
    for (NSUInteger i = 0; i < [_visibleIndexPaths count]; i++) {
        NSIndexPath *indexPath = [_visibleIndexPaths objectAtIndex:i];
        CGRect rowRect = [self rectForRowAtIndexPath:indexPath];
        if (rowRect.origin.y + rowRect.size.height > rect.origin.y &&
            rowRect.origin.y < rect.origin.y + rect.size.height) {
            [result addObject:indexPath];
        }
    }
    return result;
}

- (UITableViewCell *)cellForRowAtIndexPath:(NSIndexPath *)indexPath {
    for (NSUInteger i = 0; i < [_visibleIndexPaths count]; i++) {
        if ([[_visibleIndexPaths objectAtIndex:i] isEqual:indexPath]) {
            return [_visibleCells objectAtIndex:i];
        }
    }
    return nil;
}

- (NSArray *)visibleCells {
    return [NSArray arrayWithArray:_visibleCells];
}

- (NSArray *)indexPathsForVisibleRows {
    return [NSArray arrayWithArray:_visibleIndexPaths];
}

- (void)scrollToRowAtIndexPath:(NSIndexPath *)indexPath
              atScrollPosition:(UITableViewScrollPosition)position
                      animated:(BOOL)animated {
    CGRect rect = [self rectForRowAtIndexPath:indexPath];
    CGFloat y = _contentOffset.y;
    CGFloat viewport = _frame.size.height;
    switch (position) {
    case UITableViewScrollPositionTop:
        y = rect.origin.y;
        break;
    case UITableViewScrollPositionMiddle:
        y = rect.origin.y - (viewport - rect.size.height) / 2;
        break;
    case UITableViewScrollPositionBottom:
        y = rect.origin.y + rect.size.height - viewport;
        break;
    default:
        [self scrollRectToVisible:rect animated:animated];
        return;
    }
    CGFloat maxY = _contentSize.height - viewport;
    if (y > maxY) {
        y = maxY;
    }
    if (y < 0) {
        y = 0;
    }
    [self setContentOffset:CGPointMake(_contentOffset.x, y) animated:animated];
}

- (BOOL)gu_isSelected:(NSIndexPath *)indexPath {
    for (NSUInteger i = 0; i < [_selectedIndexPaths count]; i++) {
        if ([[_selectedIndexPaths objectAtIndex:i] isEqual:indexPath]) {
            return YES;
        }
    }
    return NO;
}

- (void)gu_applySelection:(NSIndexPath *)indexPath
                 selected:(BOOL)selected
                 animated:(BOOL)animated {
    if (selected) {
        if (!_allowsMultipleSelection) {
            NSArray *previous = [NSArray arrayWithArray:_selectedIndexPaths];
            [_selectedIndexPaths removeAllObjects];
            for (NSUInteger i = 0; i < [previous count]; i++) {
                NSIndexPath *old = [previous objectAtIndex:i];
                if (![old isEqual:indexPath]) {
                    [[self cellForRowAtIndexPath:old] setSelected:NO
                                                         animated:animated];
                }
            }
        }
        if (![self gu_isSelected:indexPath]) {
            [_selectedIndexPaths addObject:indexPath];
        }
    } else {
        for (NSUInteger i = 0; i < [_selectedIndexPaths count]; i++) {
            if ([[_selectedIndexPaths objectAtIndex:i] isEqual:indexPath]) {
                [_selectedIndexPaths removeObjectAtIndex:i];
                break;
            }
        }
    }
    [[self cellForRowAtIndexPath:indexPath] setSelected:selected
                                              animated:animated];
}

- (void)selectRowAtIndexPath:(NSIndexPath *)indexPath
                    animated:(BOOL)animated
              scrollPosition:(UITableViewScrollPosition)position {
    if (!indexPath || !_allowsSelection) {
        return;
    }
    [self gu_applySelection:indexPath selected:YES animated:animated];
    if (position != UITableViewScrollPositionNone) {
        [self scrollToRowAtIndexPath:indexPath
                    atScrollPosition:position
                            animated:animated];
    }
}

- (void)deselectRowAtIndexPath:(NSIndexPath *)indexPath animated:(BOOL)animated {
    if (!indexPath) {
        return;
    }
    [self gu_applySelection:indexPath selected:NO animated:animated];
}

- (NSIndexPath *)indexPathForSelectedRow {
    return [_selectedIndexPaths firstObject];
}

- (NSArray *)indexPathsForSelectedRows {
    return [NSArray arrayWithArray:_selectedIndexPaths];
}

// Host tap entry: delegate gates, selection, didSelect.
- (void)gu_tapSection:(NSInteger)section row:(NSInteger)row {
    NSIndexPath *indexPath = [NSIndexPath indexPathForRow:row inSection:section];
    if (!_allowsSelection) {
        return;
    }
    if (_editing && !_allowsSelectionDuringEditing &&
        !_allowsMultipleSelectionDuringEditing) {
        return;
    }
    id delegate = [self delegate];
    if ([self gu_isSelected:indexPath] &&
        (_allowsMultipleSelection || _allowsMultipleSelectionDuringEditing)) {
        if (delegate &&
            [delegate respondsToSelector:
                @selector(tableView:willDeselectRowAtIndexPath:)]) {
            NSIndexPath *allowed = [delegate tableView:self
                willDeselectRowAtIndexPath:indexPath];
            if (!allowed) {
                return;
            }
            indexPath = allowed;
        }
        [self gu_applySelection:indexPath selected:NO animated:NO];
        if (delegate &&
            [delegate respondsToSelector:
                @selector(tableView:didDeselectRowAtIndexPath:)]) {
            [delegate tableView:self didDeselectRowAtIndexPath:indexPath];
        }
        return;
    }
    if (delegate &&
        [delegate respondsToSelector:
            @selector(tableView:willSelectRowAtIndexPath:)]) {
        NSIndexPath *allowed = [delegate tableView:self
            willSelectRowAtIndexPath:indexPath];
        if (!allowed) {
            return;
        }
        indexPath = allowed;
    }
    [self gu_applySelection:indexPath selected:YES animated:NO];
    if (delegate &&
        [delegate respondsToSelector:
            @selector(tableView:didSelectRowAtIndexPath:)]) {
        [delegate tableView:self didSelectRowAtIndexPath:indexPath];
    }
}

- (void)gu_highlightSection:(NSInteger)section
                        row:(NSInteger)row
                highlighted:(BOOL)highlighted {
    NSIndexPath *indexPath = [NSIndexPath indexPathForRow:row inSection:section];
    [[self cellForRowAtIndexPath:indexPath] setHighlighted:highlighted
                                                  animated:NO];
}

- (void)beginUpdates {
    _updateDepth++;
}

- (void)endUpdates {
    if (_updateDepth > 0) {
        _updateDepth--;
    }
    if (_updateDepth == 0) {
        [self gu_relayout];
    }
}

- (void)insertSections:(NSIndexSet *)sections
      withRowAnimation:(UITableViewRowAnimation)animation {
    if (_updateDepth == 0) {
        [self gu_relayout];
    } else {
        _needsReload = YES;
    }
}

- (void)deleteSections:(NSIndexSet *)sections
      withRowAnimation:(UITableViewRowAnimation)animation {
    if (_updateDepth == 0) {
        [self gu_relayout];
    } else {
        _needsReload = YES;
    }
}

- (void)reloadSections:(NSIndexSet *)sections
      withRowAnimation:(UITableViewRowAnimation)animation {
    if (_updateDepth == 0) {
        [self gu_relayout];
    } else {
        _needsReload = YES;
    }
}

- (void)moveSection:(NSInteger)section toSection:(NSInteger)newSection {
    if (_updateDepth == 0) {
        [self gu_relayout];
    } else {
        _needsReload = YES;
    }
}

- (void)insertRowsAtIndexPaths:(NSArray *)indexPaths
              withRowAnimation:(UITableViewRowAnimation)animation {
    if (_updateDepth == 0) {
        [self gu_relayout];
    } else {
        _needsReload = YES;
    }
}

- (void)deleteRowsAtIndexPaths:(NSArray *)indexPaths
              withRowAnimation:(UITableViewRowAnimation)animation {
    if (_updateDepth == 0) {
        [self gu_relayout];
    } else {
        _needsReload = YES;
    }
}

- (void)reloadRowsAtIndexPaths:(NSArray *)indexPaths
              withRowAnimation:(UITableViewRowAnimation)animation {
    if (_updateDepth == 0) {
        [self gu_relayout];
    } else {
        _needsReload = YES;
    }
}

- (void)moveRowAtIndexPath:(NSIndexPath *)indexPath
               toIndexPath:(NSIndexPath *)newIndexPath {
    if (_updateDepth == 0) {
        [self gu_relayout];
    } else {
        _needsReload = YES;
    }
}

@end

@implementation UITableViewController

- (id)initWithStyle:(UITableViewStyle)style {
    self = [super init];
    if (!self) {
        return nil;
    }
    _tableStyle = style;
    _clearsSelectionOnViewWillAppear = YES;
    return self;
}

- (id)init {
    return [self initWithStyle:UITableViewStylePlain];
}

- (void)loadView {
    _tableView = [[UITableView alloc]
        initWithFrame:[[UIScreen mainScreen] bounds]
                style:(UITableViewStyle)_tableStyle];
    [_tableView setDataSource:self];
    [_tableView setDelegate:self];
    [self setView:_tableView];
}

- (UITableView *)tableView {
    if (!_tableView) {
        [self view];
    }
    return _tableView;
}

- (void)setTableView:(UITableView *)tableView {
    _tableView = tableView;
    [self setView:tableView];
}

- (BOOL)clearsSelectionOnViewWillAppear {
    return _clearsSelectionOnViewWillAppear;
}

- (void)setClearsSelectionOnViewWillAppear:(BOOL)clears {
    _clearsSelectionOnViewWillAppear = clears;
}

- (id)refreshControl {
    return _refreshControl;
}

- (void)setRefreshControl:(id)control {
    _refreshControl = control;
}

- (void)viewWillAppear:(BOOL)animated {
    [super viewWillAppear:animated];
    if (_clearsSelectionOnViewWillAppear && _tableView) {
        NSArray *selected = [_tableView indexPathsForSelectedRows];
        for (NSUInteger i = 0; i < [selected count]; i++) {
            [_tableView deselectRowAtIndexPath:[selected objectAtIndex:i]
                                      animated:NO];
        }
    }
}

@end

// --- UICollectionView family -----------------------------------

NSString *const UICollectionElementKindSectionHeader =
    @"UICollectionElementKindSectionHeader";
NSString *const UICollectionElementKindSectionFooter =
    @"UICollectionElementKindSectionFooter";

@implementation UICollectionReusableView

- (NSString *)reuseIdentifier {
    return _reuseIdentifier;
}

- (void)prepareForReuse {
}

- (void)applyLayoutAttributes:(UICollectionViewLayoutAttributes *)attributes {
    if (attributes) {
        [self setFrame:[attributes frame]];
        [self setAlpha:[attributes alpha]];
        [self setHidden:[attributes isHidden]];
    }
}

@end

@implementation UICollectionViewCell

- (void)gu_commonInit {
    _contentView = [[UIView alloc] initWithFrame:[self bounds]];
    [_contentView setBackgroundColor:[UIColor clearColor]];
    [self addSubview:_contentView];
}

- (id)initWithFrame:(CGRect)frame {
    self = [super initWithFrame:frame];
    if (!self) {
        return nil;
    }
    [self gu_commonInit];
    return self;
}

- (UIView *)contentView {
    return _contentView;
}

- (UIView *)backgroundView {
    return _backgroundView;
}

- (void)setBackgroundView:(UIView *)view {
    [_backgroundView removeFromSuperview];
    _backgroundView = view;
    if (view) {
        [view setFrame:[self bounds]];
        [self insertSubview:view atIndex:0];
    }
}

- (UIView *)selectedBackgroundView {
    return _selectedBackgroundView;
}

- (void)setSelectedBackgroundView:(UIView *)view {
    [_selectedBackgroundView removeFromSuperview];
    _selectedBackgroundView = view;
    if (view) {
        [view setFrame:[self bounds]];
        [view setHidden:!(_selected || _highlighted)];
        [self insertSubview:view atIndex:0];
    }
}

- (void)gu_updateSelectionVisual {
    BOOL active = _selected || _highlighted;
    if (_selectedBackgroundView) {
        [_selectedBackgroundView setHidden:!active];
    }
}

- (BOOL)isSelected {
    return _selected;
}

- (void)setSelected:(BOOL)selected {
    _selected = selected;
    [self gu_updateSelectionVisual];
}

- (BOOL)isHighlighted {
    return _highlighted;
}

- (void)setHighlighted:(BOOL)highlighted {
    _highlighted = highlighted;
    [self gu_updateSelectionVisual];
}

- (void)prepareForReuse {
    [super prepareForReuse];
    _selected = NO;
    _highlighted = NO;
    [self gu_updateSelectionVisual];
}

- (void)layoutSubviews {
    [super layoutSubviews];
    [_contentView setFrame:[self bounds]];
    [_backgroundView setFrame:[self bounds]];
    [_selectedBackgroundView setFrame:[self bounds]];
}

@end

@implementation UICollectionViewLayoutAttributes

+ (UICollectionViewLayoutAttributes *)layoutAttributesForCellWithIndexPath:(NSIndexPath *)indexPath {
    UICollectionViewLayoutAttributes *attributes = [[self alloc] init];
    if (!attributes) {
        return nil;
    }
    attributes->_indexPath = indexPath;
    attributes->_representedElementCategory = 0;
    attributes->_alpha = 1;
    return attributes;
}

+ (UICollectionViewLayoutAttributes *)layoutAttributesForSupplementaryViewOfKind:(NSString *)kind
                                                                     withIndexPath:(NSIndexPath *)indexPath {
    UICollectionViewLayoutAttributes *attributes = [[self alloc] init];
    if (!attributes) {
        return nil;
    }
    attributes->_indexPath = indexPath;
    attributes->_representedElementKind = kind;
    attributes->_representedElementCategory = 1;
    attributes->_alpha = 1;
    return attributes;
}

- (CGRect)frame {
    return _frame;
}

- (void)setFrame:(CGRect)frame {
    _frame = frame;
    _center = CGPointMake(frame.origin.x + frame.size.width / 2,
                          frame.origin.y + frame.size.height / 2);
    _size = frame.size;
}

- (NSIndexPath *)indexPath {
    return _indexPath;
}

- (NSString *)representedElementKind {
    return _representedElementKind;
}

- (NSInteger)representedElementCategory {
    return _representedElementCategory;
}

- (CGFloat)alpha {
    return _alpha;
}

- (void)setAlpha:(CGFloat)alpha {
    _alpha = alpha;
}

- (NSInteger)zIndex {
    return _zIndex;
}

- (void)setZIndex:(NSInteger)zIndex {
    _zIndex = zIndex;
}

- (CGPoint)center {
    return _center;
}

- (void)setCenter:(CGPoint)center {
    _center = center;
    _frame.origin = CGPointMake(center.x - _size.width / 2,
                                center.y - _size.height / 2);
}

- (CGSize)size {
    return _size;
}

- (void)setSize:(CGSize)size {
    _size = size;
    _frame.size = size;
}

- (BOOL)isHidden {
    return _hidden;
}

- (void)setHidden:(BOOL)hidden {
    _hidden = hidden;
}

@end

@implementation UICollectionViewLayout

- (UICollectionView *)collectionView {
    return _collectionView;
}

- (void)prepareLayout {
}

- (void)invalidateLayout {
    [_collectionView setNeedsLayout];
}

- (CGSize)collectionViewContentSize {
    return CGSizeMake(0, 0);
}

- (UICollectionViewLayoutAttributes *)layoutAttributesForItemAtIndexPath:(NSIndexPath *)indexPath {
    return nil;
}

- (UICollectionViewLayoutAttributes *)layoutAttributesForSupplementaryViewOfKind:(NSString *)kind
                                                                     atIndexPath:(NSIndexPath *)indexPath {
    return nil;
}

@end

@implementation UICollectionViewFlowLayout

- (id)init {
    self = [super init];
    if (!self) {
        return nil;
    }
    _minimumLineSpacing = 10;
    _minimumInteritemSpacing = 10;
    _itemSize = CGSizeMake(50, 50);
    _estimatedItemSize = CGSizeMake(0, 0);
    _scrollDirection = UICollectionViewScrollDirectionVertical;
    _headerReferenceSize = CGSizeMake(0, 0);
    _footerReferenceSize = CGSizeMake(0, 0);
    _sectionInset = UIEdgeInsetsMake(0, 0, 0, 0);
    return self;
}

- (CGFloat)minimumLineSpacing {
    return _minimumLineSpacing;
}

- (void)setMinimumLineSpacing:(CGFloat)spacing {
    _minimumLineSpacing = spacing;
}

- (CGFloat)minimumInteritemSpacing {
    return _minimumInteritemSpacing;
}

- (void)setMinimumInteritemSpacing:(CGFloat)spacing {
    _minimumInteritemSpacing = spacing;
}

- (CGSize)itemSize {
    return _itemSize;
}

- (void)setItemSize:(CGSize)size {
    _itemSize = size;
}

- (CGSize)estimatedItemSize {
    return _estimatedItemSize;
}

- (void)setEstimatedItemSize:(CGSize)size {
    _estimatedItemSize = size;
}

- (UICollectionViewScrollDirection)scrollDirection {
    return _scrollDirection;
}

- (void)setScrollDirection:(UICollectionViewScrollDirection)direction {
    _scrollDirection = direction;
}

- (CGSize)headerReferenceSize {
    return _headerReferenceSize;
}

- (void)setHeaderReferenceSize:(CGSize)size {
    _headerReferenceSize = size;
}

- (CGSize)footerReferenceSize {
    return _footerReferenceSize;
}

- (void)setFooterReferenceSize:(CGSize)size {
    _footerReferenceSize = size;
}

- (UIEdgeInsets)sectionInset {
    return _sectionInset;
}

- (void)setSectionInset:(UIEdgeInsets)inset {
    _sectionInset = inset;
}

- (BOOL)sectionHeadersPinToVisibleBounds {
    return _sectionHeadersPinToVisibleBounds;
}

- (void)setSectionHeadersPinToVisibleBounds:(BOOL)pins {
    _sectionHeadersPinToVisibleBounds = pins;
}

- (BOOL)sectionFootersPinToVisibleBounds {
    return _sectionFootersPinToVisibleBounds;
}

- (void)setSectionFootersPinToVisibleBounds:(BOOL)pins {
    _sectionFootersPinToVisibleBounds = pins;
}

@end

@implementation UICollectionView

- (void)gu_commonInit {
    _allowsSelection = YES;
    _prefetchingEnabled = YES;
    _cellClasses = [NSMutableDictionary dictionary];
    _supplementaryClasses = [NSMutableDictionary dictionary];
    _reusePools = [NSMutableDictionary dictionary];
    _visibleCells = [NSMutableArray array];
    _visibleIndexPaths = [NSMutableArray array];
    _sectionCounts = [NSMutableArray array];
    _selectedIndexPaths = [NSMutableArray array];
    _itemFrames = [NSMutableArray array];
    _supplementaryViews = [NSMutableArray array];
}

- (id)initWithFrame:(CGRect)frame
    collectionViewLayout:(UICollectionViewLayout *)layout {
    self = [super initWithFrame:frame];
    if (!self) {
        return nil;
    }
    [self gu_commonInit];
    [self setCollectionViewLayout:layout];
    return self;
}

- (id)initWithFrame:(CGRect)frame {
    return [self initWithFrame:frame
          collectionViewLayout:[[UICollectionViewFlowLayout alloc] init]];
}

- (UICollectionViewLayout *)collectionViewLayout {
    return _collectionViewLayout;
}

- (void)setCollectionViewLayout:(UICollectionViewLayout *)layout {
    [self setCollectionViewLayout:layout animated:NO];
}

- (void)setCollectionViewLayout:(UICollectionViewLayout *)layout
                       animated:(BOOL)animated {
    _collectionViewLayout = layout;
    if (layout) {
        layout->_collectionView = self;
    }
    _needsReload = YES;
    [self setNeedsLayout];
}

- (id)dataSource {
    return _dataSource;
}

- (void)setDataSource:(id)dataSource {
    _dataSource = dataSource;
    _needsReload = YES;
    [self setNeedsLayout];
}

- (BOOL)allowsSelection {
    return _allowsSelection;
}

- (void)setAllowsSelection:(BOOL)allows {
    _allowsSelection = allows;
}

- (BOOL)allowsMultipleSelection {
    return _allowsMultipleSelection;
}

- (void)setAllowsMultipleSelection:(BOOL)allows {
    _allowsMultipleSelection = allows;
}

- (UIView *)backgroundView {
    return _backgroundView;
}

- (void)setBackgroundView:(UIView *)view {
    [_backgroundView removeFromSuperview];
    _backgroundView = view;
    if (view) {
        [self insertSubview:view atIndex:0];
    }
}

- (BOOL)isPrefetchingEnabled {
    return _prefetchingEnabled;
}

- (void)setPrefetchingEnabled:(BOOL)enabled {
    _prefetchingEnabled = enabled;
}

- (void)registerClass:(Class)cellClass
    forCellWithReuseIdentifier:(NSString *)identifier {
    if (cellClass && identifier) {
        [_cellClasses setObject:(id)cellClass forKey:identifier];
    }
}

- (void)registerNib:(id)nib forCellWithReuseIdentifier:(NSString *)identifier {
    if (identifier) {
        [_cellClasses setObject:(id)[UICollectionViewCell class]
                         forKey:identifier];
    }
}

- (NSString *)gu_supplementaryKey:(NSString *)kind
                       identifier:(NSString *)identifier {
    return [NSString stringWithFormat:@"%@|%@", kind, identifier];
}

- (void)registerClass:(Class)viewClass
    forSupplementaryViewOfKind:(NSString *)kind
           withReuseIdentifier:(NSString *)identifier {
    if (viewClass && kind && identifier) {
        [_supplementaryClasses setObject:(id)viewClass
                                  forKey:[self gu_supplementaryKey:kind
                                                         identifier:identifier]];
    }
}

- (void)registerNib:(id)nib
    forSupplementaryViewOfKind:(NSString *)kind
           withReuseIdentifier:(NSString *)identifier {
    if (kind && identifier) {
        [_supplementaryClasses
            setObject:(id)[UICollectionReusableView class]
               forKey:[self gu_supplementaryKey:kind identifier:identifier]];
    }
}

- (UICollectionReusableView *)gu_pooledView:(NSString *)key {
    NSMutableArray *pool = [_reusePools objectForKey:key];
    if (pool && [pool count] > 0) {
        UICollectionReusableView *view = [pool lastObject];
        [pool removeLastObject];
        [view prepareForReuse];
        return view;
    }
    return nil;
}

- (UICollectionViewCell *)dequeueReusableCellWithReuseIdentifier:(NSString *)identifier
                                                    forIndexPath:(NSIndexPath *)indexPath {
    UICollectionViewCell *cell =
        (UICollectionViewCell *)[self gu_pooledView:identifier];
    if (cell) {
        return cell;
    }
    Class cellClass = (Class)[_cellClasses objectForKey:identifier];
    if (!cellClass) {
        cellClass = [UICollectionViewCell class];
    }
    cell = [[cellClass alloc] initWithFrame:CGRectMake(0, 0, 50, 50)];
    cell->_reuseIdentifier = identifier;
    return cell;
}

- (UICollectionReusableView *)dequeueReusableSupplementaryViewOfKind:(NSString *)kind
                                                 withReuseIdentifier:(NSString *)identifier
                                                        forIndexPath:(NSIndexPath *)indexPath {
    NSString *key = [self gu_supplementaryKey:kind identifier:identifier];
    UICollectionReusableView *view = [self gu_pooledView:key];
    if (view) {
        return view;
    }
    Class viewClass = (Class)[_supplementaryClasses objectForKey:key];
    if (!viewClass) {
        viewClass = [UICollectionReusableView class];
    }
    view = [[viewClass alloc] initWithFrame:CGRectMake(0, 0, 0, 0)];
    view->_reuseIdentifier = identifier;
    return view;
}

- (void)gu_recycleView:(UICollectionReusableView *)view key:(NSString *)key {
    if (view->_guRegistered) {
        IOSGuestCollectionCellUnregister(view);
        view->_guRegistered = NO;
    }
    [view removeFromSuperview];
    if (key) {
        NSMutableArray *pool = [_reusePools objectForKey:key];
        if (!pool) {
            pool = [NSMutableArray array];
            [_reusePools setObject:pool forKey:key];
        }
        [pool addObject:view];
    }
}

- (void)gu_relayout {
    _needsReload = NO;
    for (NSUInteger i = 0; i < [_visibleCells count]; i++) {
        UICollectionViewCell *cell = [_visibleCells objectAtIndex:i];
        [self gu_recycleView:cell key:[cell reuseIdentifier]];
    }
    [_visibleCells removeAllObjects];
    [_visibleIndexPaths removeAllObjects];
    for (NSUInteger i = 0; i < [_supplementaryViews count]; i++) {
        UICollectionReusableView *view = [_supplementaryViews objectAtIndex:i];
        [view removeFromSuperview];
    }
    [_supplementaryViews removeAllObjects];
    [_sectionCounts removeAllObjects];
    [_itemFrames removeAllObjects];
    if (!_dataSource) {
        [self setContentSize:CGSizeMake(_frame.size.width, 0)];
        return;
    }
    UICollectionViewFlowLayout *flow =
        [_collectionViewLayout isKindOfClass:[UICollectionViewFlowLayout class]]
            ? (UICollectionViewFlowLayout *)_collectionViewLayout
            : nil;
    id delegate = [self delegate];
    NSInteger sections = 1;
    if ([_dataSource respondsToSelector:
            @selector(numberOfSectionsInCollectionView:)]) {
        sections = [_dataSource numberOfSectionsInCollectionView:self];
    }
    if (sections < 0) {
        sections = 0;
    }
    BOOL horizontal = flow &&
        [flow scrollDirection] == UICollectionViewScrollDirectionHorizontal;
    CGFloat width = _frame.size.width;
    CGFloat height = _frame.size.height;
    CGFloat cursor = 0;
    for (NSInteger section = 0; section < sections; section++) {
        UIEdgeInsets inset = flow ? [flow sectionInset]
                                  : UIEdgeInsetsMake(0, 0, 0, 0);
        CGFloat lineSpacing = flow ? [flow minimumLineSpacing] : 10;
        CGFloat interitemSpacing = flow ? [flow minimumInteritemSpacing] : 10;
        CGSize headerSize = flow ? [flow headerReferenceSize]
                                 : CGSizeMake(0, 0);
        CGSize footerSize = flow ? [flow footerReferenceSize]
                                 : CGSizeMake(0, 0);
        if (delegate &&
            [delegate respondsToSelector:
                @selector(collectionView:layout:insetForSectionAtIndex:)]) {
            inset = [delegate collectionView:self
                                      layout:_collectionViewLayout
                        insetForSectionAtIndex:section];
        }
        if (delegate &&
            [delegate respondsToSelector:
                @selector(collectionView:layout:minimumLineSpacingForSectionAtIndex:)]) {
            lineSpacing = [delegate collectionView:self
                                            layout:_collectionViewLayout
                minimumLineSpacingForSectionAtIndex:section];
        }
        if (delegate &&
            [delegate respondsToSelector:
                @selector(collectionView:layout:minimumInteritemSpacingForSectionAtIndex:)]) {
            interitemSpacing = [delegate collectionView:self
                                                 layout:_collectionViewLayout
                minimumInteritemSpacingForSectionAtIndex:section];
        }
        if (delegate &&
            [delegate respondsToSelector:
                @selector(collectionView:layout:referenceSizeForHeaderInSection:)]) {
            headerSize = [delegate collectionView:self
                                           layout:_collectionViewLayout
                referenceSizeForHeaderInSection:section];
        }
        if (delegate &&
            [delegate respondsToSelector:
                @selector(collectionView:layout:referenceSizeForFooterInSection:)]) {
            footerSize = [delegate collectionView:self
                                           layout:_collectionViewLayout
                referenceSizeForFooterInSection:section];
        }
        cursor += horizontal ? inset.left : inset.top;
        if (headerSize.height > 0 || headerSize.width > 0) {
            NSIndexPath *headerPath =
                [NSIndexPath indexPathForItem:0 inSection:section];
            if ([_dataSource respondsToSelector:
                    @selector(collectionView:viewForSupplementaryElementOfKind:atIndexPath:)]) {
                UICollectionReusableView *header = [_dataSource
                    collectionView:self
                    viewForSupplementaryElementOfKind:
                        UICollectionElementKindSectionHeader
                    atIndexPath:headerPath];
                if (header) {
                    if (horizontal) {
                        [header setFrame:CGRectMake(cursor, inset.top,
                                                    headerSize.width,
                                                    headerSize.height)];
                    } else {
                        [header setFrame:CGRectMake(inset.left, cursor,
                                                    width - inset.left -
                                                        inset.right,
                                                    headerSize.height)];
                    }
                    [self addSubview:header];
                    [_supplementaryViews addObject:header];
                }
            }
            cursor += horizontal ? headerSize.width : headerSize.height;
        }
        NSInteger items = [_dataSource collectionView:self
                              numberOfItemsInSection:section];
        if (items < 0) {
            items = 0;
        }
        [_sectionCounts addObject:[NSNumber numberWithInteger:items]];
        CGFloat lineStart = cursor;
        CGFloat lineCross = horizontal ? inset.top : inset.left;
        CGFloat lineExtent = 0;
        for (NSInteger item = 0; item < items; item++) {
            NSIndexPath *indexPath =
                [NSIndexPath indexPathForItem:item inSection:section];
            CGSize itemSize = flow ? [flow itemSize] : CGSizeMake(50, 50);
            if (delegate &&
                [delegate respondsToSelector:
                    @selector(collectionView:layout:sizeForItemAtIndexPath:)]) {
                itemSize = [delegate collectionView:self
                                             layout:_collectionViewLayout
                              sizeForItemAtIndexPath:indexPath];
            }
            CGRect frame;
            if (horizontal) {
                if (lineCross + itemSize.height >
                        height - inset.bottom &&
                    lineCross > inset.top) {
                    lineStart += lineExtent + lineSpacing;
                    lineCross = inset.top;
                    lineExtent = 0;
                }
                frame = CGRectMake(lineStart, lineCross, itemSize.width,
                                   itemSize.height);
                lineCross += itemSize.height + interitemSpacing;
                if (itemSize.width > lineExtent) {
                    lineExtent = itemSize.width;
                }
            } else {
                if (lineCross + itemSize.width > width - inset.right &&
                    lineCross > inset.left) {
                    lineStart += lineExtent + lineSpacing;
                    lineCross = inset.left;
                    lineExtent = 0;
                }
                frame = CGRectMake(lineCross, lineStart, itemSize.width,
                                   itemSize.height);
                lineCross += itemSize.width + interitemSpacing;
                if (itemSize.height > lineExtent) {
                    lineExtent = itemSize.height;
                }
            }
            [_itemFrames addObject:[NSValue valueWithCGRect:frame]];
            UICollectionViewCell *cell = [_dataSource collectionView:self
                                          cellForItemAtIndexPath:indexPath];
            if (!cell) {
                cell = [[UICollectionViewCell alloc] initWithFrame:frame];
            }
            [cell setFrame:frame];
            [cell setSelected:[self gu_isSelected:indexPath]];
            [self addSubview:cell];
            [cell layoutIfNeeded];
            IOSGuestCollectionCellRegister(cell, self, section, item);
            cell->_guRegistered = YES;
            [_visibleCells addObject:cell];
            [_visibleIndexPaths addObject:indexPath];
            if (delegate &&
                [delegate respondsToSelector:
                    @selector(collectionView:willDisplayCell:forItemAtIndexPath:)]) {
                [delegate collectionView:self willDisplayCell:cell
                    forItemAtIndexPath:indexPath];
            }
        }
        cursor = lineStart + lineExtent;
        if (footerSize.height > 0 || footerSize.width > 0) {
            NSIndexPath *footerPath =
                [NSIndexPath indexPathForItem:0 inSection:section];
            if ([_dataSource respondsToSelector:
                    @selector(collectionView:viewForSupplementaryElementOfKind:atIndexPath:)]) {
                UICollectionReusableView *footer = [_dataSource
                    collectionView:self
                    viewForSupplementaryElementOfKind:
                        UICollectionElementKindSectionFooter
                    atIndexPath:footerPath];
                if (footer) {
                    if (horizontal) {
                        [footer setFrame:CGRectMake(cursor, inset.top,
                                                    footerSize.width,
                                                    footerSize.height)];
                    } else {
                        [footer setFrame:CGRectMake(inset.left, cursor,
                                                    width - inset.left -
                                                        inset.right,
                                                    footerSize.height)];
                    }
                    [self addSubview:footer];
                    [_supplementaryViews addObject:footer];
                }
            }
            cursor += horizontal ? footerSize.width : footerSize.height;
        }
        cursor += horizontal ? inset.right : inset.bottom;
    }
    if (horizontal) {
        [self setContentSize:CGSizeMake(cursor, height)];
    } else {
        [self setContentSize:CGSizeMake(width, cursor)];
    }
}

- (void)reloadData {
    [self gu_relayout];
}

- (void)layoutSubviews {
    [super layoutSubviews];
    if (_needsReload) {
        [self gu_relayout];
    }
    if (_backgroundView) {
        [_backgroundView setFrame:[self bounds]];
    }
}

- (void)setFrame:(CGRect)frame {
    CGFloat oldWidth = _frame.size.width;
    CGFloat oldHeight = _frame.size.height;
    [super setFrame:frame];
    if ((frame.size.width != oldWidth || frame.size.height != oldHeight) &&
        _dataSource) {
        [self gu_relayout];
    }
}

- (NSInteger)numberOfSections {
    return (NSInteger)[_sectionCounts count];
}

- (NSInteger)numberOfItemsInSection:(NSInteger)section {
    if (section < 0 || (NSUInteger)section >= [_sectionCounts count]) {
        return 0;
    }
    return [[_sectionCounts objectAtIndex:(NSUInteger)section] integerValue];
}

- (UICollectionViewCell *)cellForItemAtIndexPath:(NSIndexPath *)indexPath {
    for (NSUInteger i = 0; i < [_visibleIndexPaths count]; i++) {
        if ([[_visibleIndexPaths objectAtIndex:i] isEqual:indexPath]) {
            return [_visibleCells objectAtIndex:i];
        }
    }
    return nil;
}

- (NSIndexPath *)indexPathForCell:(UICollectionViewCell *)cell {
    NSUInteger index = [_visibleCells indexOfObject:cell];
    if (index == (NSUInteger)-1) {
        return nil;
    }
    return [_visibleIndexPaths objectAtIndex:index];
}

- (NSArray *)visibleCells {
    return [NSArray arrayWithArray:_visibleCells];
}

- (NSArray *)indexPathsForVisibleItems {
    return [NSArray arrayWithArray:_visibleIndexPaths];
}

- (UICollectionViewLayoutAttributes *)layoutAttributesForItemAtIndexPath:(NSIndexPath *)indexPath {
    for (NSUInteger i = 0; i < [_visibleIndexPaths count]; i++) {
        if ([[_visibleIndexPaths objectAtIndex:i] isEqual:indexPath]) {
            UICollectionViewLayoutAttributes *attributes =
                [UICollectionViewLayoutAttributes
                    layoutAttributesForCellWithIndexPath:indexPath];
            [attributes setFrame:[[_itemFrames objectAtIndex:i] CGRectValue]];
            return attributes;
        }
    }
    return nil;
}

- (UICollectionViewLayoutAttributes *)layoutAttributesForSupplementaryElementOfKind:(NSString *)kind
                                                                        atIndexPath:(NSIndexPath *)indexPath {
    return [UICollectionViewLayoutAttributes
        layoutAttributesForSupplementaryViewOfKind:kind withIndexPath:indexPath];
}

- (BOOL)gu_isSelected:(NSIndexPath *)indexPath {
    for (NSUInteger i = 0; i < [_selectedIndexPaths count]; i++) {
        if ([[_selectedIndexPaths objectAtIndex:i] isEqual:indexPath]) {
            return YES;
        }
    }
    return NO;
}

- (void)gu_applySelection:(NSIndexPath *)indexPath selected:(BOOL)selected {
    if (selected) {
        if (!_allowsMultipleSelection) {
            NSArray *previous = [NSArray arrayWithArray:_selectedIndexPaths];
            [_selectedIndexPaths removeAllObjects];
            for (NSUInteger i = 0; i < [previous count]; i++) {
                NSIndexPath *old = [previous objectAtIndex:i];
                if (![old isEqual:indexPath]) {
                    [[self cellForItemAtIndexPath:old] setSelected:NO];
                }
            }
        }
        if (![self gu_isSelected:indexPath]) {
            [_selectedIndexPaths addObject:indexPath];
        }
    } else {
        for (NSUInteger i = 0; i < [_selectedIndexPaths count]; i++) {
            if ([[_selectedIndexPaths objectAtIndex:i] isEqual:indexPath]) {
                [_selectedIndexPaths removeObjectAtIndex:i];
                break;
            }
        }
    }
    [[self cellForItemAtIndexPath:indexPath] setSelected:selected];
}

- (void)selectItemAtIndexPath:(NSIndexPath *)indexPath
                     animated:(BOOL)animated
               scrollPosition:(UICollectionViewScrollPosition)position {
    if (!indexPath || !_allowsSelection) {
        return;
    }
    [self gu_applySelection:indexPath selected:YES];
    if (position != UICollectionViewScrollPositionNone) {
        [self scrollToItemAtIndexPath:indexPath
                     atScrollPosition:position
                             animated:animated];
    }
}

- (void)deselectItemAtIndexPath:(NSIndexPath *)indexPath animated:(BOOL)animated {
    if (!indexPath) {
        return;
    }
    [self gu_applySelection:indexPath selected:NO];
}

- (NSArray *)indexPathsForSelectedItems {
    return [NSArray arrayWithArray:_selectedIndexPaths];
}

- (void)scrollToItemAtIndexPath:(NSIndexPath *)indexPath
               atScrollPosition:(UICollectionViewScrollPosition)position
                       animated:(BOOL)animated {
    UICollectionViewLayoutAttributes *attributes =
        [self layoutAttributesForItemAtIndexPath:indexPath];
    if (!attributes) {
        return;
    }
    CGRect frame = [attributes frame];
    CGFloat x = _contentOffset.x;
    CGFloat y = _contentOffset.y;
    if (position & UICollectionViewScrollPositionTop) {
        y = frame.origin.y;
    } else if (position & UICollectionViewScrollPositionCenteredVertically) {
        y = frame.origin.y - (_frame.size.height - frame.size.height) / 2;
    } else if (position & UICollectionViewScrollPositionBottom) {
        y = frame.origin.y + frame.size.height - _frame.size.height;
    }
    if (position & UICollectionViewScrollPositionLeft) {
        x = frame.origin.x;
    } else if (position & UICollectionViewScrollPositionCenteredHorizontally) {
        x = frame.origin.x - (_frame.size.width - frame.size.width) / 2;
    } else if (position & UICollectionViewScrollPositionRight) {
        x = frame.origin.x + frame.size.width - _frame.size.width;
    }
    if (position == UICollectionViewScrollPositionNone) {
        [self scrollRectToVisible:frame animated:animated];
        return;
    }
    CGFloat maxX = _contentSize.width - _frame.size.width;
    CGFloat maxY = _contentSize.height - _frame.size.height;
    if (x > maxX) {
        x = maxX;
    }
    if (y > maxY) {
        y = maxY;
    }
    if (x < 0) {
        x = 0;
    }
    if (y < 0) {
        y = 0;
    }
    [self setContentOffset:CGPointMake(x, y) animated:animated];
}

// Host tap entry: delegate gates, selection, didSelect.
- (void)gu_tapSection:(NSInteger)section item:(NSInteger)item {
    NSIndexPath *indexPath = [NSIndexPath indexPathForItem:item inSection:section];
    if (!_allowsSelection) {
        return;
    }
    id delegate = [self delegate];
    if ([self gu_isSelected:indexPath] && _allowsMultipleSelection) {
        if (delegate &&
            [delegate respondsToSelector:
                @selector(collectionView:shouldDeselectItemAtIndexPath:)]) {
            if (![delegate collectionView:self
                    shouldDeselectItemAtIndexPath:indexPath]) {
                return;
            }
        }
        [self gu_applySelection:indexPath selected:NO];
        if (delegate &&
            [delegate respondsToSelector:
                @selector(collectionView:didDeselectItemAtIndexPath:)]) {
            [delegate collectionView:self
                didDeselectItemAtIndexPath:indexPath];
        }
        return;
    }
    if (delegate &&
        [delegate respondsToSelector:
            @selector(collectionView:shouldSelectItemAtIndexPath:)]) {
        if (![delegate collectionView:self
                shouldSelectItemAtIndexPath:indexPath]) {
            return;
        }
    }
    [self gu_applySelection:indexPath selected:YES];
    if (delegate &&
        [delegate respondsToSelector:
            @selector(collectionView:didSelectItemAtIndexPath:)]) {
        [delegate collectionView:self didSelectItemAtIndexPath:indexPath];
    }
}

- (void)gu_highlightSection:(NSInteger)section
                       item:(NSInteger)item
                highlighted:(BOOL)highlighted {
    NSIndexPath *indexPath = [NSIndexPath indexPathForItem:item inSection:section];
    [[self cellForItemAtIndexPath:indexPath] setHighlighted:highlighted];
}

- (void)insertSections:(NSIndexSet *)sections {
    [self gu_relayout];
}

- (void)deleteSections:(NSIndexSet *)sections {
    [self gu_relayout];
}

- (void)reloadSections:(NSIndexSet *)sections {
    [self gu_relayout];
}

- (void)moveSection:(NSInteger)section toSection:(NSInteger)newSection {
    [self gu_relayout];
}

- (void)insertItemsAtIndexPaths:(NSArray *)indexPaths {
    [self gu_relayout];
}

- (void)deleteItemsAtIndexPaths:(NSArray *)indexPaths {
    [self gu_relayout];
}

- (void)reloadItemsAtIndexPaths:(NSArray *)indexPaths {
    [self gu_relayout];
}

- (void)moveItemAtIndexPath:(NSIndexPath *)indexPath
                toIndexPath:(NSIndexPath *)newIndexPath {
    [self gu_relayout];
}

- (void)performBatchUpdates:(void (^)(void))updates
                 completion:(void (^)(BOOL finished))completion {
    if (updates) {
        updates();
    }
    [self gu_relayout];
    if (completion) {
        completion(YES);
    }
}

@end

@implementation UICollectionViewController

- (id)initWithCollectionViewLayout:(UICollectionViewLayout *)layout {
    self = [super init];
    if (!self) {
        return nil;
    }
    _collectionView = [[UICollectionView alloc]
        initWithFrame:[[UIScreen mainScreen] bounds]
        collectionViewLayout:layout];
    [_collectionView setDataSource:self];
    [_collectionView setDelegate:self];
    _clearsSelectionOnViewWillAppear = YES;
    return self;
}

- (id)init {
    return [self initWithCollectionViewLayout:
        [[UICollectionViewFlowLayout alloc] init]];
}

- (void)loadView {
    [self setView:_collectionView];
}

- (UICollectionView *)collectionView {
    if (!_collectionView) {
        [self view];
    }
    return _collectionView;
}

- (void)setCollectionView:(UICollectionView *)collectionView {
    _collectionView = collectionView;
    [self setView:collectionView];
}

- (BOOL)clearsSelectionOnViewWillAppear {
    return _clearsSelectionOnViewWillAppear;
}

- (void)setClearsSelectionOnViewWillAppear:(BOOL)clears {
    _clearsSelectionOnViewWillAppear = clears;
}

- (void)viewWillAppear:(BOOL)animated {
    [super viewWillAppear:animated];
    if (_clearsSelectionOnViewWillAppear && _collectionView) {
        NSArray *selected = [_collectionView indexPathsForSelectedItems];
        for (NSUInteger i = 0; i < [selected count]; i++) {
            [_collectionView deselectItemAtIndexPath:[selected objectAtIndex:i]
                                            animated:NO];
        }
    }
}

@end

// --- NSValue geometry ------------------------------------------

// --- UISwitch -------------------------------------------------

@implementation UISwitch

- (id)initWithFrame:(CGRect)frame {
    self = [super initWithFrame:frame];
    if (!self) {
        return nil;
    }
    _on = NO;
    _preferredStyle = UISwitchStyleAutomatic;
    return self;
}

- (BOOL)isOn {
    return _on;
}

- (void)setOn:(BOOL)on {
    [self setOn:on animated:NO];
}

- (void)setOn:(BOOL)on animated:(BOOL)animated {
    _on = on;
    IOSGuestSwitchSetOn(self, on ? 1 : 0);
    [self setNeedsDisplay];
}

- (UIColor *)onTintColor {
    return _onTintColor;
}

- (void)setOnTintColor:(UIColor *)color {
    _onTintColor = color;
    double r, g, b, a;
    NSInteger has;
    gu_color_parts(color, &r, &g, &b, &a, &has);
    IOSGuestSwitchSetTint(self, 0, r, g, b, a, has);
    [self setNeedsDisplay];
}

- (UIColor *)thumbTintColor {
    return _thumbTintColor;
}

- (void)setThumbTintColor:(UIColor *)color {
    _thumbTintColor = color;
    double r, g, b, a;
    NSInteger has;
    gu_color_parts(color, &r, &g, &b, &a, &has);
    IOSGuestSwitchSetTint(self, 1, r, g, b, a, has);
    [self setNeedsDisplay];
}

- (void)setTintColor:(UIColor *)color {
    [super setTintColor:color];
    double r, g, b, a;
    NSInteger has;
    gu_color_parts(color, &r, &g, &b, &a, &has);
    IOSGuestSwitchSetTint(self, 2, r, g, b, a, has);
}

- (UIImage *)onImage {
    return _onImage;
}

- (void)setOnImage:(UIImage *)image {
    _onImage = image;
    if (!image) {
        IOSGuestSwitchSetImage(self, 0, "", 17, 0, 2, 0, 0);
        return;
    }
    IOSGuestSwitchSetImage(self, 0, [image->_name UTF8String],
                           image->_pointSize, image->_weight,
                           image->_symbolScale, image->_kind,
                           image->_hostToken);
}

- (UIImage *)offImage {
    return _offImage;
}

- (void)setOffImage:(UIImage *)image {
    _offImage = image;
    if (!image) {
        IOSGuestSwitchSetImage(self, 1, "", 17, 0, 2, 0, 0);
        return;
    }
    IOSGuestSwitchSetImage(self, 1, [image->_name UTF8String],
                           image->_pointSize, image->_weight,
                           image->_symbolScale, image->_kind,
                           image->_hostToken);
}

- (NSInteger)preferredStyle {
    return _preferredStyle;
}

- (void)setPreferredStyle:(NSInteger)style {
    _preferredStyle = style;
    IOSGuestSwitchSetStyle(self, style);
}

- (CGSize)intrinsicContentSize {
    return CGSizeMake(51, 31);
}

- (CGSize)sizeThatFits:(CGSize)size {
    return CGSizeMake(51, 31);
}

- (void)gu_syncOn:(NSInteger)on {
    _on = on != 0;
}

@end

// --- UISlider -------------------------------------------------

@implementation UISlider

- (id)initWithFrame:(CGRect)frame {
    self = [super initWithFrame:frame];
    if (!self) {
        return nil;
    }
    _value = 0;
    _minimumValue = 0;
    _maximumValue = 1;
    _continuous = YES;
    _thumbImages = [NSMutableDictionary dictionary];
    _minTrackImages = [NSMutableDictionary dictionary];
    _maxTrackImages = [NSMutableDictionary dictionary];
    return self;
}

- (float)value {
    return _value;
}

- (void)setValue:(float)value {
    [self setValue:value animated:NO];
}

- (void)setValue:(float)value animated:(BOOL)animated {
    _value = (float)gu_clamp(value, _minimumValue, _maximumValue);
    IOSGuestSliderSetValue(self, _value);
    [self setNeedsDisplay];
}

- (float)minimumValue {
    return _minimumValue;
}

- (void)setMinimumValue:(float)value {
    _minimumValue = value;
    IOSGuestSliderSetRange(self, _minimumValue, _maximumValue);
    [self setNeedsDisplay];
}

- (float)maximumValue {
    return _maximumValue;
}

- (void)setMaximumValue:(float)value {
    _maximumValue = value;
    IOSGuestSliderSetRange(self, _minimumValue, _maximumValue);
    [self setNeedsDisplay];
}

- (BOOL)isContinuous {
    return _continuous;
}

- (void)setContinuous:(BOOL)continuous {
    _continuous = continuous;
    IOSGuestSliderSetContinuous(self, continuous ? 1 : 0);
}

- (UIColor *)minimumTrackTintColor {
    return _minimumTrackTintColor;
}

- (void)setMinimumTrackTintColor:(UIColor *)color {
    _minimumTrackTintColor = color;
    double r, g, b, a;
    NSInteger has;
    gu_color_parts(color, &r, &g, &b, &a, &has);
    IOSGuestSliderSetTint(self, 0, r, g, b, a, has);
    [self setNeedsDisplay];
}

- (UIColor *)maximumTrackTintColor {
    return _maximumTrackTintColor;
}

- (void)setMaximumTrackTintColor:(UIColor *)color {
    _maximumTrackTintColor = color;
    double r, g, b, a;
    NSInteger has;
    gu_color_parts(color, &r, &g, &b, &a, &has);
    IOSGuestSliderSetTint(self, 1, r, g, b, a, has);
    [self setNeedsDisplay];
}

- (UIColor *)thumbTintColor {
    return _thumbTintColor;
}

- (void)setThumbTintColor:(UIColor *)color {
    _thumbTintColor = color;
    double r, g, b, a;
    NSInteger has;
    gu_color_parts(color, &r, &g, &b, &a, &has);
    IOSGuestSliderSetTint(self, 2, r, g, b, a, has);
    [self setNeedsDisplay];
}

- (void)gu_bridgeSliderImage:(UIImage *)image which:(NSInteger)which state:(UIControlState)state {
    if (!image) {
        IOSGuestSliderSetImage(self, which, "", 17, 0, 2, 0, (NSInteger)state, 0);
        return;
    }
    IOSGuestSliderSetImage(self, which, [image->_name UTF8String],
                           image->_pointSize, image->_weight,
                           image->_symbolScale, image->_kind,
                           (NSInteger)state, image->_hostToken);
}

- (UIImage *)minimumValueImage {
    return _minimumValueImage;
}

- (void)setMinimumValueImage:(UIImage *)image {
    _minimumValueImage = image;
    [self gu_bridgeSliderImage:image which:0 state:UIControlStateNormal];
    [self setNeedsDisplay];
}

- (UIImage *)maximumValueImage {
    return _maximumValueImage;
}

- (void)setMaximumValueImage:(UIImage *)image {
    _maximumValueImage = image;
    [self gu_bridgeSliderImage:image which:1 state:UIControlStateNormal];
    [self setNeedsDisplay];
}

- (void)setThumbImage:(UIImage *)image forState:(UIControlState)state {
    NSNumber *key = [NSNumber numberWithUnsignedLong:(unsigned long)state];
    if (image) {
        [_thumbImages setObject:image forKey:key];
    } else {
        [_thumbImages removeObjectForKey:key];
    }
    [self gu_bridgeSliderImage:image which:4 state:state];
    [self setNeedsDisplay];
}

- (UIImage *)thumbImageForState:(UIControlState)state {
    UIImage *image = [_thumbImages objectForKey:[NSNumber numberWithUnsignedLong:(unsigned long)state]];
    if (!image && state != UIControlStateNormal) {
        image = [_thumbImages objectForKey:[NSNumber numberWithUnsignedLong:UIControlStateNormal]];
    }
    return image;
}

- (UIImage *)currentThumbImage {
    return [self thumbImageForState:[self state]];
}

- (void)setMinimumTrackImage:(UIImage *)image forState:(UIControlState)state {
    NSNumber *key = [NSNumber numberWithUnsignedLong:(unsigned long)state];
    if (image) {
        [_minTrackImages setObject:image forKey:key];
    } else {
        [_minTrackImages removeObjectForKey:key];
    }
    [self gu_bridgeSliderImage:image which:2 state:state];
    [self setNeedsDisplay];
}

- (UIImage *)minimumTrackImageForState:(UIControlState)state {
    UIImage *image = [_minTrackImages objectForKey:[NSNumber numberWithUnsignedLong:(unsigned long)state]];
    if (!image && state != UIControlStateNormal) {
        image = [_minTrackImages objectForKey:[NSNumber numberWithUnsignedLong:UIControlStateNormal]];
    }
    return image;
}

- (UIImage *)currentMinimumTrackImage {
    return [self minimumTrackImageForState:[self state]];
}

- (void)setMaximumTrackImage:(UIImage *)image forState:(UIControlState)state {
    NSNumber *key = [NSNumber numberWithUnsignedLong:(unsigned long)state];
    if (image) {
        [_maxTrackImages setObject:image forKey:key];
    } else {
        [_maxTrackImages removeObjectForKey:key];
    }
    [self gu_bridgeSliderImage:image which:3 state:state];
    [self setNeedsDisplay];
}

- (UIImage *)maximumTrackImageForState:(UIControlState)state {
    UIImage *image = [_maxTrackImages objectForKey:[NSNumber numberWithUnsignedLong:(unsigned long)state]];
    if (!image && state != UIControlStateNormal) {
        image = [_maxTrackImages objectForKey:[NSNumber numberWithUnsignedLong:UIControlStateNormal]];
    }
    return image;
}

- (UIImage *)currentMaximumTrackImage {
    return [self maximumTrackImageForState:[self state]];
}

- (CGRect)trackRectForBounds:(CGRect)bounds {
    return CGRectMake(bounds.origin.x + 12, bounds.origin.y + (bounds.size.height - 4) / 2,
                      bounds.size.width - 24, 4);
}

- (CGRect)thumbRectForBounds:(CGRect)bounds trackRect:(CGRect)rect value:(float)value {
    CGFloat fraction = 0;
    if (_maximumValue > _minimumValue) {
        fraction = (value - _minimumValue) / (_maximumValue - _minimumValue);
    }
    CGFloat x = rect.origin.x + fraction * rect.size.width - 14;
    return CGRectMake(x, bounds.origin.y + (bounds.size.height - 28) / 2, 28, 28);
}

- (CGRect)minimumValueImageRectForBounds:(CGRect)bounds {
    CGSize size = _minimumValueImage ? [_minimumValueImage size] : CGSizeMake(0, 0);
    return CGRectMake(bounds.origin.x, bounds.origin.y + (bounds.size.height - size.height) / 2,
                      size.width, size.height);
}

- (CGRect)maximumValueImageRectForBounds:(CGRect)bounds {
    CGSize size = _maximumValueImage ? [_maximumValueImage size] : CGSizeMake(0, 0);
    return CGRectMake(bounds.origin.x + bounds.size.width - size.width,
                      bounds.origin.y + (bounds.size.height - size.height) / 2,
                      size.width, size.height);
}

- (CGSize)intrinsicContentSize {
    return CGSizeMake(-1, 31);
}

- (CGSize)sizeThatFits:(CGSize)size {
    return CGSizeMake(size.width, 31);
}

- (void)gu_syncValue:(CGFloat)value {
    _value = value;
}

@end

// --- UIStepper ------------------------------------------------

@implementation UIStepper

- (id)initWithFrame:(CGRect)frame {
    self = [super initWithFrame:frame];
    if (!self) {
        return nil;
    }
    _value = 0;
    _minimumValue = 0;
    _maximumValue = 100;
    _stepValue = 1;
    _wraps = NO;
    _autorepeat = YES;
    _continuous = YES;
    _incrementImages = [NSMutableDictionary dictionary];
    _decrementImages = [NSMutableDictionary dictionary];
    _backgroundImages = [NSMutableDictionary dictionary];
    _dividerImages = [NSMutableDictionary dictionary];
    return self;
}

- (void)gu_bridgeProps {
    IOSGuestStepperSetProps(self, _minimumValue, _maximumValue, _stepValue,
                            _wraps ? 1 : 0, _autorepeat ? 1 : 0,
                            _continuous ? 1 : 0);
}

- (CGFloat)value {
    return _value;
}

- (void)setValue:(CGFloat)value {
    _value = gu_clamp(value, _minimumValue, _maximumValue);
    IOSGuestStepperSetValue(self, _value);
    [self setNeedsDisplay];
}

- (CGFloat)minimumValue {
    return _minimumValue;
}

- (void)setMinimumValue:(CGFloat)value {
    _minimumValue = value;
    [self gu_bridgeProps];
}

- (CGFloat)maximumValue {
    return _maximumValue;
}

- (void)setMaximumValue:(CGFloat)value {
    _maximumValue = value;
    [self gu_bridgeProps];
}

- (CGFloat)stepValue {
    return _stepValue;
}

- (void)setStepValue:(CGFloat)value {
    _stepValue = value;
    [self gu_bridgeProps];
}

- (BOOL)wraps {
    return _wraps;
}

- (void)setWraps:(BOOL)wraps {
    _wraps = wraps;
    [self gu_bridgeProps];
}

- (BOOL)autorepeat {
    return _autorepeat;
}

- (void)setAutorepeat:(BOOL)autorepeat {
    _autorepeat = autorepeat;
    [self gu_bridgeProps];
}

- (BOOL)isContinuous {
    return _continuous;
}

- (void)setContinuous:(BOOL)continuous {
    _continuous = continuous;
    [self gu_bridgeProps];
}

- (void)gu_bridgeStepperImage:(UIImage *)image which:(NSInteger)which state:(UIControlState)state {
    if (!image) {
        IOSGuestStepperSetImage(self, which, "", 17, 0, 2, 0, (NSInteger)state, 0);
        return;
    }
    IOSGuestStepperSetImage(self, which, [image->_name UTF8String],
                            image->_pointSize, image->_weight,
                            image->_symbolScale, image->_kind,
                            (NSInteger)state, image->_hostToken);
}

- (void)setIncrementImage:(UIImage *)image forState:(UIControlState)state {
    NSNumber *key = [NSNumber numberWithUnsignedLong:(unsigned long)state];
    if (image) {
        [_incrementImages setObject:image forKey:key];
    } else {
        [_incrementImages removeObjectForKey:key];
    }
    [self gu_bridgeStepperImage:image which:0 state:state];
    [self setNeedsDisplay];
}

- (UIImage *)incrementImageForState:(UIControlState)state {
    UIImage *image = [_incrementImages objectForKey:[NSNumber numberWithUnsignedLong:(unsigned long)state]];
    if (!image && state != UIControlStateNormal) {
        image = [_incrementImages objectForKey:[NSNumber numberWithUnsignedLong:UIControlStateNormal]];
    }
    return image;
}

- (void)setDecrementImage:(UIImage *)image forState:(UIControlState)state {
    NSNumber *key = [NSNumber numberWithUnsignedLong:(unsigned long)state];
    if (image) {
        [_decrementImages setObject:image forKey:key];
    } else {
        [_decrementImages removeObjectForKey:key];
    }
    [self gu_bridgeStepperImage:image which:1 state:state];
    [self setNeedsDisplay];
}

- (UIImage *)decrementImageForState:(UIControlState)state {
    UIImage *image = [_decrementImages objectForKey:[NSNumber numberWithUnsignedLong:(unsigned long)state]];
    if (!image && state != UIControlStateNormal) {
        image = [_decrementImages objectForKey:[NSNumber numberWithUnsignedLong:UIControlStateNormal]];
    }
    return image;
}

- (void)setBackgroundImage:(UIImage *)image forState:(UIControlState)state {
    NSNumber *key = [NSNumber numberWithUnsignedLong:(unsigned long)state];
    if (image) {
        [_backgroundImages setObject:image forKey:key];
    } else {
        [_backgroundImages removeObjectForKey:key];
    }
    [self gu_bridgeStepperImage:image which:2 state:state];
    [self setNeedsDisplay];
}

- (UIImage *)backgroundImageForState:(UIControlState)state {
    UIImage *image = [_backgroundImages objectForKey:[NSNumber numberWithUnsignedLong:(unsigned long)state]];
    if (!image && state != UIControlStateNormal) {
        image = [_backgroundImages objectForKey:[NSNumber numberWithUnsignedLong:UIControlStateNormal]];
    }
    return image;
}

- (void)setDividerImage:(UIImage *)image forLeftSegmentState:(UIControlState)leftState rightSegmentState:(UIControlState)rightState {
    NSNumber *key = [NSNumber numberWithUnsignedLong:(unsigned long)(leftState * 16 + rightState)];
    if (image) {
        [_dividerImages setObject:image forKey:key];
    } else {
        [_dividerImages removeObjectForKey:key];
    }
    [self gu_bridgeStepperImage:image which:3 state:leftState * 16 + rightState];
    [self setNeedsDisplay];
}

- (UIImage *)dividerImageForLeftSegmentState:(UIControlState)leftState rightSegmentState:(UIControlState)rightState {
    return [_dividerImages objectForKey:[NSNumber numberWithUnsignedLong:(unsigned long)(leftState * 16 + rightState)]];
}

- (CGSize)intrinsicContentSize {
    return CGSizeMake(94, 29);
}

- (CGSize)sizeThatFits:(CGSize)size {
    return CGSizeMake(94, 29);
}

- (void)gu_syncValue:(CGFloat)value {
    _value = value;
}

@end

// --- UISegmentedControl ---------------------------------------

static NSMutableDictionary *gu_segment_new(NSString *title, UIImage *image) {
    NSMutableDictionary *segment = [NSMutableDictionary dictionary];
    if (title) {
        [segment setObject:title forKey:@"title"];
    }
    if (image) {
        [segment setObject:image forKey:@"image"];
    }
    [segment setObject:[NSNumber numberWithBool:YES] forKey:@"enabled"];
    [segment setObject:[NSNumber numberWithDouble:0] forKey:@"width"];
    [segment setObject:[NSNumber numberWithDouble:0] forKey:@"offsetX"];
    [segment setObject:[NSNumber numberWithDouble:0] forKey:@"offsetY"];
    return segment;
}

@implementation UISegmentedControl

- (id)initWithFrame:(CGRect)frame {
    self = [super initWithFrame:frame];
    if (!self) {
        return nil;
    }
    _segments = [NSMutableArray array];
    _selectedSegmentIndex = UISegmentedControlNoSegment;
    _momentary = NO;
    _apportionsSegmentWidthsByContent = NO;
    _backgroundImages = [NSMutableDictionary dictionary];
    _dividerImages = [NSMutableDictionary dictionary];
    _titleTextAttributes = [NSMutableDictionary dictionary];
    return self;
}

- (id)initWithItems:(NSArray *)items {
    self = [self initWithFrame:CGRectMake(0, 0, 0, 32)];
    if (!self) {
        return nil;
    }
    for (NSUInteger itemIndex = 0; itemIndex < [items count]; itemIndex++) {
        id item = [items objectAtIndex:itemIndex];
        if ([item isKindOfClass:[NSString class]]) {
            [_segments addObject:gu_segment_new((NSString *)item, nil)];
        } else if ([item isKindOfClass:[UIImage class]]) {
            [_segments addObject:gu_segment_new(nil, (UIImage *)item)];
        } else {
            [_segments addObject:gu_segment_new(nil, nil)];
        }
    }
    [self gu_bridgeSegments];
    CGSize fit = [self intrinsicContentSize];
    [self setFrame:CGRectMake(0, 0, fit.width, fit.height)];
    return self;
}

- (void)gu_bridgeSegments {
    IOSGuestSegmentedSetCount(self, (NSInteger)[_segments count]);
    for (NSUInteger index = 0; index < [_segments count]; index++) {
        NSMutableDictionary *segment = [_segments objectAtIndex:index];
        NSString *title = [segment objectForKey:@"title"];
        UIImage *image = [segment objectForKey:@"image"];
        IOSGuestSegmentedSetTitle(self, (NSInteger)index,
                                  title ? [title UTF8String] : "", title ? 1 : 0);
        if (image) {
            IOSGuestSegmentedSetImage(self, (NSInteger)index,
                                      [image->_name UTF8String],
                                      image->_pointSize, image->_weight,
                                      image->_symbolScale, image->_kind,
                                      image->_hostToken);
        }
        IOSGuestSegmentedSetWidth(self, (NSInteger)index,
                                  [[segment objectForKey:@"width"] doubleValue]);
        IOSGuestSegmentedSetEnabled(self, (NSInteger)index,
                                    [[segment objectForKey:@"enabled"] boolValue] ? 1 : 0);
    }
    IOSGuestSegmentedSetSelected(self, _selectedSegmentIndex);
}

- (NSMutableDictionary *)gu_segmentAt:(NSUInteger)index {
    if (index >= [_segments count]) {
        return nil;
    }
    return [_segments objectAtIndex:index];
}

- (void)insertSegmentWithTitle:(NSString *)title atIndex:(NSUInteger)segment animated:(BOOL)animated {
    NSUInteger at = segment > [_segments count] ? [_segments count] : segment;
    [_segments insertObject:gu_segment_new(title, nil) atIndex:at];
    [self gu_bridgeSegments];
    [self invalidateIntrinsicContentSize];
    [self setNeedsDisplay];
}

- (void)insertSegmentWithImage:(UIImage *)image atIndex:(NSUInteger)segment animated:(BOOL)animated {
    NSUInteger at = segment > [_segments count] ? [_segments count] : segment;
    [_segments insertObject:gu_segment_new(nil, image) atIndex:at];
    [self gu_bridgeSegments];
    [self invalidateIntrinsicContentSize];
    [self setNeedsDisplay];
}

- (void)removeSegmentAtIndex:(NSUInteger)segment animated:(BOOL)animated {
    if (segment >= [_segments count]) {
        return;
    }
    [_segments removeObjectAtIndex:segment];
    if (_selectedSegmentIndex == (NSInteger)segment) {
        _selectedSegmentIndex = UISegmentedControlNoSegment;
    } else if (_selectedSegmentIndex > (NSInteger)segment) {
        _selectedSegmentIndex -= 1;
    }
    [self gu_bridgeSegments];
    [self invalidateIntrinsicContentSize];
    [self setNeedsDisplay];
}

- (void)removeAllSegments {
    [_segments removeAllObjects];
    _selectedSegmentIndex = UISegmentedControlNoSegment;
    [self gu_bridgeSegments];
    [self invalidateIntrinsicContentSize];
    [self setNeedsDisplay];
}

- (void)setTitle:(NSString *)title forSegmentAtIndex:(NSUInteger)segment {
    NSMutableDictionary *entry = [self gu_segmentAt:segment];
    if (!entry) {
        return;
    }
    if (title) {
        [entry setObject:title forKey:@"title"];
    } else {
        [entry removeObjectForKey:@"title"];
    }
    IOSGuestSegmentedSetTitle(self, (NSInteger)segment,
                              title ? [title UTF8String] : "", title ? 1 : 0);
    [self invalidateIntrinsicContentSize];
    [self setNeedsDisplay];
}

- (NSString *)titleForSegmentAtIndex:(NSUInteger)segment {
    return [[self gu_segmentAt:segment] objectForKey:@"title"];
}

- (void)setImage:(UIImage *)image forSegmentAtIndex:(NSUInteger)segment {
    NSMutableDictionary *entry = [self gu_segmentAt:segment];
    if (!entry) {
        return;
    }
    if (image) {
        [entry setObject:image forKey:@"image"];
    } else {
        [entry removeObjectForKey:@"image"];
    }
    if (image) {
        IOSGuestSegmentedSetImage(self, (NSInteger)segment,
                                  [image->_name UTF8String],
                                  image->_pointSize, image->_weight,
                                  image->_symbolScale, image->_kind,
                                  image->_hostToken);
    } else {
        IOSGuestSegmentedSetImage(self, (NSInteger)segment, "", 17, 0, 2, 0, 0);
    }
    [self invalidateIntrinsicContentSize];
    [self setNeedsDisplay];
}

- (UIImage *)imageForSegmentAtIndex:(NSUInteger)segment {
    return [[self gu_segmentAt:segment] objectForKey:@"image"];
}

- (void)setWidth:(CGFloat)width forSegmentAtIndex:(NSUInteger)segment {
    NSMutableDictionary *entry = [self gu_segmentAt:segment];
    if (!entry) {
        return;
    }
    [entry setObject:[NSNumber numberWithDouble:width] forKey:@"width"];
    IOSGuestSegmentedSetWidth(self, (NSInteger)segment, width);
    [self invalidateIntrinsicContentSize];
    [self setNeedsDisplay];
}

- (CGFloat)widthForSegmentAtIndex:(NSUInteger)segment {
    return [[[self gu_segmentAt:segment] objectForKey:@"width"] doubleValue];
}

- (void)setContentOffset:(CGSize)offset forSegmentAtIndex:(NSUInteger)segment {
    NSMutableDictionary *entry = [self gu_segmentAt:segment];
    if (!entry) {
        return;
    }
    [entry setObject:[NSNumber numberWithDouble:offset.width] forKey:@"offsetX"];
    [entry setObject:[NSNumber numberWithDouble:offset.height] forKey:@"offsetY"];
    [self setNeedsDisplay];
}

- (CGSize)contentOffsetForSegmentAtIndex:(NSUInteger)segment {
    NSMutableDictionary *entry = [self gu_segmentAt:segment];
    return CGSizeMake([[entry objectForKey:@"offsetX"] doubleValue],
                      [[entry objectForKey:@"offsetY"] doubleValue]);
}

- (void)setEnabled:(BOOL)enabled forSegmentAtIndex:(NSUInteger)segment {
    NSMutableDictionary *entry = [self gu_segmentAt:segment];
    if (!entry) {
        return;
    }
    [entry setObject:[NSNumber numberWithBool:enabled] forKey:@"enabled"];
    IOSGuestSegmentedSetEnabled(self, (NSInteger)segment, enabled ? 1 : 0);
    [self setNeedsDisplay];
}

- (BOOL)isEnabledForSegmentAtIndex:(NSUInteger)segment {
    NSNumber *enabled = [[self gu_segmentAt:segment] objectForKey:@"enabled"];
    return enabled ? [enabled boolValue] : YES;
}

- (NSUInteger)numberOfSegments {
    return [_segments count];
}

- (NSInteger)selectedSegmentIndex {
    return _selectedSegmentIndex;
}

- (void)setSelectedSegmentIndex:(NSInteger)index {
    NSInteger count = (NSInteger)[_segments count];
    if (index < 0 || count == 0) {
        _selectedSegmentIndex = UISegmentedControlNoSegment;
    } else {
        _selectedSegmentIndex = index >= count ? count - 1 : index;
    }
    IOSGuestSegmentedSetSelected(self, _selectedSegmentIndex);
    [self setNeedsDisplay];
}

- (BOOL)isMomentary {
    return _momentary;
}

- (void)setMomentary:(BOOL)momentary {
    _momentary = momentary;
    IOSGuestSegmentedSetProps(self, momentary ? 1 : 0,
                              _apportionsSegmentWidthsByContent ? 1 : 0);
}

- (BOOL)apportionsSegmentWidthsByContent {
    return _apportionsSegmentWidthsByContent;
}

- (void)setApportionsSegmentWidthsByContent:(BOOL)apportions {
    _apportionsSegmentWidthsByContent = apportions;
    IOSGuestSegmentedSetProps(self, _momentary ? 1 : 0, apportions ? 1 : 0);
    [self setNeedsDisplay];
}

- (UIColor *)selectedSegmentTintColor {
    return _selectedSegmentTintColor;
}

- (void)setSelectedSegmentTintColor:(UIColor *)color {
    _selectedSegmentTintColor = color;
    double r, g, b, a;
    NSInteger has;
    gu_color_parts(color, &r, &g, &b, &a, &has);
    IOSGuestSegmentedSetTint(self, 0, r, g, b, a, has);
    [self setNeedsDisplay];
}

- (void)setTintColor:(UIColor *)color {
    [super setTintColor:color];
    double r, g, b, a;
    NSInteger has;
    gu_color_parts(color, &r, &g, &b, &a, &has);
    IOSGuestSegmentedSetTint(self, 1, r, g, b, a, has);
}

- (void)setBackgroundImage:(UIImage *)image forState:(UIControlState)state barMetrics:(NSInteger)metrics {
    NSNumber *key = [NSNumber numberWithUnsignedLong:(unsigned long)(state * 4 + metrics)];
    if (image) {
        [_backgroundImages setObject:image forKey:key];
    } else {
        [_backgroundImages removeObjectForKey:key];
    }
    [self setNeedsDisplay];
}

- (UIImage *)backgroundImageForState:(UIControlState)state barMetrics:(NSInteger)metrics {
    return [_backgroundImages objectForKey:[NSNumber numberWithUnsignedLong:(unsigned long)(state * 4 + metrics)]];
}

- (void)setDividerImage:(UIImage *)image forLeftSegmentState:(UIControlState)leftState rightSegmentState:(UIControlState)rightState barMetrics:(NSInteger)metrics {
    NSNumber *key = [NSNumber numberWithUnsignedLong:(unsigned long)((leftState * 16 + rightState) * 4 + metrics)];
    if (image) {
        [_dividerImages setObject:image forKey:key];
    } else {
        [_dividerImages removeObjectForKey:key];
    }
    [self setNeedsDisplay];
}

- (UIImage *)dividerImageForLeftSegmentState:(UIControlState)leftState rightSegmentState:(UIControlState)rightState barMetrics:(NSInteger)metrics {
    return [_dividerImages objectForKey:[NSNumber numberWithUnsignedLong:(unsigned long)((leftState * 16 + rightState) * 4 + metrics)]];
}

- (void)setTitleTextAttributes:(NSDictionary *)attributes forState:(UIControlState)state {
    NSNumber *key = [NSNumber numberWithUnsignedLong:(unsigned long)state];
    if (attributes) {
        [_titleTextAttributes setObject:attributes forKey:key];
    } else {
        [_titleTextAttributes removeObjectForKey:key];
    }
    [self setNeedsDisplay];
}

- (NSDictionary *)titleTextAttributesForState:(UIControlState)state {
    return [_titleTextAttributes objectForKey:[NSNumber numberWithUnsignedLong:(unsigned long)state]];
}

- (CGSize)intrinsicContentSize {
    CGFloat width = 0;
    UIFont *font = [UIFont systemFontOfSize:13];
    for (NSUInteger segmentIndex = 0; segmentIndex < [_segments count]; segmentIndex++) {
        NSMutableDictionary *segment = [_segments objectAtIndex:segmentIndex];
        CGFloat explicit = [[segment objectForKey:@"width"] doubleValue];
        if (explicit > 0) {
            width += explicit;
            continue;
        }
        NSString *title = [segment objectForKey:@"title"];
        UIImage *image = [segment objectForKey:@"image"];
        if (title) {
            width += gu_measure_line(font, title) + 24;
        } else if (image) {
            width += [image size].width + 24;
        } else {
            width += 24;
        }
    }
    return CGSizeMake(width, 32);
}

- (CGSize)sizeThatFits:(CGSize)size {
    CGSize intrinsic = [self intrinsicContentSize];
    if (size.width > 0 && intrinsic.width > size.width) {
        intrinsic.width = size.width;
    }
    return intrinsic;
}

- (void)gu_syncSelected:(NSInteger)index {
    _selectedSegmentIndex = index;
}

@end

// --- UIProgressView -------------------------------------------

@implementation UIProgressView

- (id)initWithFrame:(CGRect)frame {
    self = [super initWithFrame:frame];
    if (!self) {
        return nil;
    }
    _progress = 0;
    _progressViewStyle = UIProgressViewStyleDefault;
    return self;
}

- (id)initWithProgressViewStyle:(NSInteger)style {
    self = [self initWithFrame:CGRectMake(0, 0, 0, 2)];
    if (!self) {
        return nil;
    }
    _progressViewStyle = style;
    IOSGuestProgressSetStyle(self, style);
    return self;
}

- (float)progress {
    return _progress;
}

- (void)setProgress:(float)progress {
    [self setProgress:progress animated:NO];
}

- (void)setProgress:(float)progress animated:(BOOL)animated {
    _progress = (float)gu_clamp(progress, 0, 1);
    IOSGuestProgressSet(self, _progress);
    [self setNeedsDisplay];
}

- (NSInteger)progressViewStyle {
    return _progressViewStyle;
}

- (void)setProgressViewStyle:(NSInteger)style {
    _progressViewStyle = style;
    IOSGuestProgressSetStyle(self, style);
    [self setNeedsDisplay];
}

- (UIColor *)progressTintColor {
    return _progressTintColor;
}

- (void)setProgressTintColor:(UIColor *)color {
    _progressTintColor = color;
    double r, g, b, a;
    NSInteger has;
    gu_color_parts(color, &r, &g, &b, &a, &has);
    IOSGuestProgressSetTint(self, 0, r, g, b, a, has);
    [self setNeedsDisplay];
}

- (UIColor *)trackTintColor {
    return _trackTintColor;
}

- (void)setTrackTintColor:(UIColor *)color {
    _trackTintColor = color;
    double r, g, b, a;
    NSInteger has;
    gu_color_parts(color, &r, &g, &b, &a, &has);
    IOSGuestProgressSetTint(self, 1, r, g, b, a, has);
    [self setNeedsDisplay];
}

- (UIImage *)progressImage {
    return _progressImage;
}

- (void)setProgressImage:(UIImage *)image {
    _progressImage = image;
    if (!image) {
        IOSGuestProgressSetImage(self, 0, "", 17, 0, 2, 0, 0);
        return;
    }
    IOSGuestProgressSetImage(self, 0, [image->_name UTF8String],
                             image->_pointSize, image->_weight,
                             image->_symbolScale, image->_kind,
                             image->_hostToken);
}

- (UIImage *)trackImage {
    return _trackImage;
}

- (void)setTrackImage:(UIImage *)image {
    _trackImage = image;
    if (!image) {
        IOSGuestProgressSetImage(self, 1, "", 17, 0, 2, 0, 0);
        return;
    }
    IOSGuestProgressSetImage(self, 1, [image->_name UTF8String],
                             image->_pointSize, image->_weight,
                             image->_symbolScale, image->_kind,
                             image->_hostToken);
}

- (id)observedProgress {
    return _observedProgress;
}

- (void)setObservedProgress:(id)progress {
    _observedProgress = progress;
}

- (CGSize)intrinsicContentSize {
    return CGSizeMake(-1, 2);
}

- (CGSize)sizeThatFits:(CGSize)size {
    return CGSizeMake(size.width, 2);
}

- (void)gu_syncProgress:(CGFloat)progress {
    _progress = progress;
}

@end

// --- UIActivityIndicatorView ----------------------------------

@implementation UIActivityIndicatorView

- (id)initWithFrame:(CGRect)frame {
    self = [super initWithFrame:frame];
    if (!self) {
        return nil;
    }
    _activityIndicatorViewStyle = UIActivityIndicatorViewStyleMedium;
    _animating = NO;
    _hidesWhenStopped = YES;
    return self;
}

- (id)initWithActivityIndicatorStyle:(NSInteger)style {
    CGFloat size = (style == UIActivityIndicatorViewStyleLarge ||
                    style == UIActivityIndicatorViewStyleWhiteLarge) ? 37 : 20;
    self = [self initWithFrame:CGRectMake(0, 0, size, size)];
    if (!self) {
        return nil;
    }
    _activityIndicatorViewStyle = style;
    IOSGuestIndicatorSet(self, style, 0, 1);
    return self;
}

- (void)gu_bridgeState {
    IOSGuestIndicatorSet(self, _activityIndicatorViewStyle,
                         _animating ? 1 : 0, _hidesWhenStopped ? 1 : 0);
}

- (void)startAnimating {
    _animating = YES;
    [self gu_bridgeState];
    [self setNeedsDisplay];
}

- (void)stopAnimating {
    _animating = NO;
    [self gu_bridgeState];
    [self setNeedsDisplay];
}

- (BOOL)isAnimating {
    return _animating;
}

- (void)setHidesWhenStopped:(BOOL)hides {
    _hidesWhenStopped = hides;
    [self gu_bridgeState];
}

- (BOOL)hidesWhenStopped {
    return _hidesWhenStopped;
}

- (void)setActivityIndicatorViewStyle:(NSInteger)style {
    _activityIndicatorViewStyle = style;
    [self gu_bridgeState];
    [self invalidateIntrinsicContentSize];
    [self setNeedsDisplay];
}

- (NSInteger)activityIndicatorViewStyle {
    return _activityIndicatorViewStyle;
}

- (void)setColor:(UIColor *)color {
    _color = color;
    double r, g, b, a;
    NSInteger has;
    gu_color_parts(color, &r, &g, &b, &a, &has);
    IOSGuestIndicatorSetColor(self, r, g, b, a, has);
    [self setNeedsDisplay];
}

- (UIColor *)color {
    return _color;
}

- (CGSize)intrinsicContentSize {
    CGFloat size = (_activityIndicatorViewStyle == UIActivityIndicatorViewStyleLarge ||
                    _activityIndicatorViewStyle == UIActivityIndicatorViewStyleWhiteLarge) ? 37 : 20;
    return CGSizeMake(size, size);
}

- (CGSize)sizeThatFits:(CGSize)size {
    return [self intrinsicContentSize];
}

- (void)gu_syncAnimating:(NSInteger)animating {
    _animating = animating != 0;
}

@end

// --- Gesture recognizers --------------------------------------
//
// The guest recognizer owns the API surface and target
// list; the host mirror recognizer runs the touch state
// machine. Props bridge on every set; the drain path
// syncs state back through gu_syncGestureState before
// delivering targets, so handlers read current values.

@implementation UIGestureRecognizer

- (NSInteger)gu_kind {
    return 0;
}

- (id)init {
    self = [super init];
    if (!self) {
        return nil;
    }
    _state = UIGestureRecognizerStatePossible;
    _enabled = YES;
    _cancelsTouchesInView = YES;
    _delaysTouchesBegan = NO;
    _delaysTouchesEnded = YES;
    _requiresExclusiveTouchType = NO;
    _targets = [NSMutableArray array];
    _failRequirements = [NSMutableArray array];
    _location = CGPointMake(0, 0);
    _numberOfTouches = 0;
    _kind = [self gu_kind];
    IOSGuestGestureCreated(self, _kind);
    _bridgeCreated = YES;
    [self gu_bridgeProps];
    return self;
}

- (id)initWithTarget:(id)target action:(SEL)action {
    self = [self init];
    if (!self) {
        return nil;
    }
    [self addTarget:target action:action];
    return self;
}

- (void)gu_bridgeProps {
    IOSGuestGestureSetPropsA(self, _enabled ? 1 : 0,
                             _cancelsTouchesInView ? 1 : 0,
                             _delaysTouchesBegan ? 1 : 0,
                             _delaysTouchesEnded ? 1 : 0,
                             _requiresExclusiveTouchType ? 1 : 0, _delegate);
}

- (void)addTarget:(id)target action:(SEL)action {
    if (!action) {
        return;
    }
    NSString *actionName = [NSString stringWithUTF8String:(const char *)action];
    NSDictionary *entry = [NSDictionary dictionaryWithObjectsAndKeys:
        target ? target : (id)[NSNull null], @"target",
        actionName, @"action", nil];
    [_targets addObject:entry];
    IOSGuestGestureAddTarget(self, target, (const char *)action);
}

- (void)removeTarget:(id)target action:(SEL)action {
    NSString *actionName = action
        ? [NSString stringWithUTF8String:(const char *)action] : nil;
    NSMutableArray *kept = [NSMutableArray array];
    for (NSUInteger i = 0; i < [_targets count]; i++) {
        NSDictionary *entry = [_targets objectAtIndex:i];
        id entryTarget = [entry objectForKey:@"target"];
        if (entryTarget == [NSNull null]) {
            entryTarget = nil;
        }
        NSString *entryAction = [entry objectForKey:@"action"];
        BOOL targetMatches = target == nil || entryTarget == target;
        BOOL actionMatches = actionName == nil ||
                             [entryAction isEqualToString:actionName];
        if (!(targetMatches && actionMatches)) {
            [kept addObject:entry];
        }
    }
    _targets = kept;
    IOSGuestGestureRemoveTarget(self, target,
                                action ? (const char *)action : "",
                                action ? 1 : 0);
}

- (NSInteger)state {
    return _state;
}

- (UIView *)view {
    return _view;
}

- (id)delegate {
    return _delegate;
}

- (void)setDelegate:(id)delegate {
    _delegate = delegate;
    [self gu_bridgeProps];
}

- (BOOL)isEnabled {
    return _enabled;
}

- (void)setEnabled:(BOOL)enabled {
    _enabled = enabled;
    [self gu_bridgeProps];
}

- (BOOL)cancelsTouchesInView {
    return _cancelsTouchesInView;
}

- (void)setCancelsTouchesInView:(BOOL)cancels {
    _cancelsTouchesInView = cancels;
    [self gu_bridgeProps];
}

- (BOOL)delaysTouchesBegan {
    return _delaysTouchesBegan;
}

- (void)setDelaysTouchesBegan:(BOOL)delays {
    _delaysTouchesBegan = delays;
    [self gu_bridgeProps];
}

- (BOOL)delaysTouchesEnded {
    return _delaysTouchesEnded;
}

- (void)setDelaysTouchesEnded:(BOOL)delays {
    _delaysTouchesEnded = delays;
    [self gu_bridgeProps];
}

- (BOOL)requiresExclusiveTouchType {
    return _requiresExclusiveTouchType;
}

- (void)setRequiresExclusiveTouchType:(BOOL)requires {
    _requiresExclusiveTouchType = requires;
    [self gu_bridgeProps];
}

- (NSString *)name {
    return _name;
}

- (void)setName:(NSString *)name {
    _name = name;
    IOSGuestGestureSetName(self, name ? [name UTF8String] : "",
                           name ? 1 : 0);
}

- (void)requireGestureRecognizerToFail:(UIGestureRecognizer *)other {
    if (!other) {
        return;
    }
    [_failRequirements addObject:other];
    IOSGuestGestureRequireFail(self, other);
}

- (BOOL)canPreventGestureRecognizer:(UIGestureRecognizer *)other {
    return YES;
}

- (BOOL)canBePreventedByGestureRecognizer:(UIGestureRecognizer *)other {
    return YES;
}

- (BOOL)shouldRequireFailureOfGestureRecognizer:(UIGestureRecognizer *)other {
    return [_failRequirements containsObject:other];
}

- (BOOL)shouldBeRequiredToFailByGestureRecognizer:(UIGestureRecognizer *)other {
    return [other shouldRequireFailureOfGestureRecognizer:self];
}

- (CGPoint)locationInView:(UIView *)view {
    if (!view || view == _view || !_view) {
        return _location;
    }
    return [_view convertPoint:_location toView:view];
}

- (CGPoint)locationOfTouch:(NSUInteger)touchIndex inView:(UIView *)view {
    return [self locationInView:view];
}

- (NSUInteger)numberOfTouches {
    return (NSUInteger)_numberOfTouches;
}

- (void)reset {
    _state = UIGestureRecognizerStatePossible;
    _numberOfTouches = 0;
    IOSGuestGestureReset(self);
}

- (void)touchesBegan:(NSSet *)touches withEvent:(UIEvent *)event {
}

- (void)touchesMoved:(NSSet *)touches withEvent:(UIEvent *)event {
}

- (void)touchesEnded:(NSSet *)touches withEvent:(UIEvent *)event {
}

- (void)touchesCancelled:(NSSet *)touches withEvent:(UIEvent *)event {
}

- (void)pressesBegan:(NSSet *)presses withEvent:(UIEvent *)event {
}

- (void)pressesChanged:(NSSet *)presses withEvent:(UIEvent *)event {
}

- (void)pressesEnded:(NSSet *)presses withEvent:(UIEvent *)event {
}

- (void)pressesCancelled:(NSSet *)presses withEvent:(UIEvent *)event {
}

- (void)gu_syncGestureState:(NSInteger)state locationX:(double)x
    locationY:(double)y translationX:(double)tx translationY:(double)ty
    velocityX:(double)vx velocityY:(double)vy scale:(double)scale
    rotation:(double)rotation touchCount:(NSInteger)touchCount {
    _state = state;
    _location = CGPointMake(x, y);
    _numberOfTouches = touchCount;
    if ([self isKindOfClass:[UIPanGestureRecognizer class]]) {
        UIPanGestureRecognizer *pan = (UIPanGestureRecognizer *)self;
        pan->_translation = CGPointMake(tx, ty);
        pan->_velocity = CGPointMake(vx, vy);
    }
    if ([self isKindOfClass:[UIPinchGestureRecognizer class]]) {
        UIPinchGestureRecognizer *pinch = (UIPinchGestureRecognizer *)self;
        pinch->_scale = scale;
        pinch->_velocity = vx;
    }
    if ([self isKindOfClass:[UIRotationGestureRecognizer class]]) {
        UIRotationGestureRecognizer *rot =
            (UIRotationGestureRecognizer *)self;
        rot->_rotation = rotation;
        rot->_velocity = vx;
    }
}

- (BOOL)gu_shouldBegin {
    if (_delegate &&
        [_delegate respondsToSelector:@selector(gestureRecognizerShouldBegin:)]) {
        return [_delegate gestureRecognizerShouldBegin:self];
    }
    return YES;
}

- (BOOL)gu_shouldRecognizeSimultaneouslyWith:(UIGestureRecognizer *)other {
    if (_delegate &&
        [_delegate respondsToSelector:@selector(gestureRecognizer:shouldRecognizeSimultaneouslyWithGestureRecognizer:)]) {
        return [_delegate gestureRecognizer:self
            shouldRecognizeSimultaneouslyWithGestureRecognizer:other];
    }
    return NO;
}

- (BOOL)gu_shouldReceiveTouch:(UITouch *)touch {
    if (_delegate &&
        [_delegate respondsToSelector:@selector(gestureRecognizer:shouldReceiveTouch:)]) {
        return [_delegate gestureRecognizer:self shouldReceiveTouch:touch];
    }
    return YES;
}

@end

@implementation UITapGestureRecognizer

- (NSInteger)gu_kind {
    return 0;
}

- (id)init {
    self = [super init];
    if (!self) {
        return nil;
    }
    _numberOfTapsRequired = 1;
    _numberOfTouchesRequired = 1;
    _buttonMask = 0;
    [self gu_bridgeTapProps];
    return self;
}

- (void)gu_bridgeTapProps {
    IOSGuestGestureSetPropsB(self, (NSInteger)_numberOfTapsRequired,
                             (NSInteger)_numberOfTouchesRequired, 1, 0);
    IOSGuestGestureSetPropsD(self, 0, 0, _buttonMask);
}

- (NSUInteger)numberOfTapsRequired {
    return _numberOfTapsRequired;
}

- (void)setNumberOfTapsRequired:(NSUInteger)taps {
    _numberOfTapsRequired = taps;
    [self gu_bridgeTapProps];
}

- (NSUInteger)numberOfTouchesRequired {
    return _numberOfTouchesRequired;
}

- (void)setNumberOfTouchesRequired:(NSUInteger)touches {
    _numberOfTouchesRequired = touches;
    [self gu_bridgeTapProps];
}

- (NSInteger)buttonMask {
    return _buttonMask;
}

- (void)setButtonMask:(NSInteger)mask {
    _buttonMask = mask;
    [self gu_bridgeTapProps];
}

@end

@implementation UILongPressGestureRecognizer

- (NSInteger)gu_kind {
    return 1;
}

- (id)init {
    self = [super init];
    if (!self) {
        return nil;
    }
    _minimumPressDuration = 0.5;
    _numberOfTouchesRequired = 1;
    _numberOfTapsRequired = 0;
    _allowableMovement = 10;
    _buttonMask = 0;
    [self gu_bridgeLongProps];
    return self;
}

- (void)gu_bridgeLongProps {
    IOSGuestGestureSetPropsB(self, (NSInteger)_numberOfTapsRequired,
                             (NSInteger)_numberOfTouchesRequired, 1, 0);
    IOSGuestGestureSetPropsC(self, _minimumPressDuration,
                             _allowableMovement);
    IOSGuestGestureSetPropsD(self, 0, 0, _buttonMask);
}

- (NSTimeInterval)minimumPressDuration {
    return _minimumPressDuration;
}

- (void)setMinimumPressDuration:(NSTimeInterval)duration {
    _minimumPressDuration = duration;
    [self gu_bridgeLongProps];
}

- (NSUInteger)numberOfTouchesRequired {
    return _numberOfTouchesRequired;
}

- (void)setNumberOfTouchesRequired:(NSUInteger)touches {
    _numberOfTouchesRequired = touches;
    [self gu_bridgeLongProps];
}

- (NSUInteger)numberOfTapsRequired {
    return _numberOfTapsRequired;
}

- (void)setNumberOfTapsRequired:(NSUInteger)taps {
    _numberOfTapsRequired = taps;
    [self gu_bridgeLongProps];
}

- (CGFloat)allowableMovement {
    return _allowableMovement;
}

- (void)setAllowableMovement:(CGFloat)movement {
    _allowableMovement = movement;
    [self gu_bridgeLongProps];
}

- (NSInteger)buttonMask {
    return _buttonMask;
}

- (void)setButtonMask:(NSInteger)mask {
    _buttonMask = mask;
    [self gu_bridgeLongProps];
}

@end

@implementation UIPanGestureRecognizer

- (NSInteger)gu_kind {
    return 2;
}

- (id)init {
    self = [super init];
    if (!self) {
        return nil;
    }
    _translation = CGPointMake(0, 0);
    _velocity = CGPointMake(0, 0);
    _minimumNumberOfTouches = 1;
    _maximumNumberOfTouches = 0;
    _buttonMask = 0;
    [self gu_bridgePanProps];
    return self;
}

- (void)gu_bridgePanProps {
    IOSGuestGestureSetPropsB(self, 0, 1,
                             (NSInteger)_minimumNumberOfTouches,
                             (NSInteger)_maximumNumberOfTouches);
    IOSGuestGestureSetPropsD(self, 0, 0, _buttonMask);
}

- (CGPoint)translationInView:(UIView *)view {
    if (!view || view == _view || !_view) {
        return _translation;
    }
    CGPoint origin = [_view convertPoint:CGPointMake(0, 0) toView:view];
    CGPoint moved = [_view convertPoint:_translation toView:view];
    return CGPointMake(moved.x - origin.x, moved.y - origin.y);
}

- (void)setTranslation:(CGPoint)translation inView:(UIView *)view {
    _translation = translation;
    IOSGuestGestureSetTranslation(self, translation.x, translation.y);
}

- (CGPoint)velocityInView:(UIView *)view {
    return _velocity;
}

- (NSUInteger)minimumNumberOfTouches {
    return _minimumNumberOfTouches;
}

- (void)setMinimumNumberOfTouches:(NSUInteger)touches {
    _minimumNumberOfTouches = touches;
    [self gu_bridgePanProps];
}

- (NSUInteger)maximumNumberOfTouches {
    return _maximumNumberOfTouches;
}

- (void)setMaximumNumberOfTouches:(NSUInteger)touches {
    _maximumNumberOfTouches = touches;
    [self gu_bridgePanProps];
}

- (NSInteger)buttonMask {
    return _buttonMask;
}

- (void)setButtonMask:(NSInteger)mask {
    _buttonMask = mask;
    [self gu_bridgePanProps];
}

@end

@implementation UIScreenEdgePanGestureRecognizer

- (NSInteger)gu_kind {
    return 6;
}

- (id)init {
    self = [super init];
    if (!self) {
        return nil;
    }
    _edges = UIRectEdgeNone;
    [self gu_bridgeEdgeProps];
    return self;
}

- (void)gu_bridgeEdgeProps {
    IOSGuestGestureSetPropsD(self, 0, _edges, _buttonMask);
}

- (NSInteger)edges {
    return _edges;
}

- (void)setEdges:(NSInteger)edges {
    _edges = edges;
    [self gu_bridgeEdgeProps];
}

@end

@implementation UISwipeGestureRecognizer

- (NSInteger)gu_kind {
    return 3;
}

- (id)init {
    self = [super init];
    if (!self) {
        return nil;
    }
    _direction = UISwipeGestureRecognizerDirectionRight;
    _numberOfTouchesRequired = 1;
    _buttonMask = 0;
    [self gu_bridgeSwipeProps];
    return self;
}

- (void)gu_bridgeSwipeProps {
    IOSGuestGestureSetPropsB(self, 0,
                             (NSInteger)_numberOfTouchesRequired, 1, 0);
    IOSGuestGestureSetPropsD(self, _direction, 0, _buttonMask);
}

- (NSInteger)direction {
    return _direction;
}

- (void)setDirection:(NSInteger)direction {
    _direction = direction;
    [self gu_bridgeSwipeProps];
}

- (NSUInteger)numberOfTouchesRequired {
    return _numberOfTouchesRequired;
}

- (void)setNumberOfTouchesRequired:(NSUInteger)touches {
    _numberOfTouchesRequired = touches;
    [self gu_bridgeSwipeProps];
}

- (NSInteger)buttonMask {
    return _buttonMask;
}

- (void)setButtonMask:(NSInteger)mask {
    _buttonMask = mask;
    [self gu_bridgeSwipeProps];
}

@end

@implementation UIPinchGestureRecognizer

- (NSInteger)gu_kind {
    return 4;
}

- (id)init {
    self = [super init];
    if (!self) {
        return nil;
    }
    _scale = 1;
    _velocity = 0;
    return self;
}

- (CGFloat)scale {
    return _scale;
}

- (void)setScale:(CGFloat)scale {
    _scale = scale;
    IOSGuestGestureSetScaleRotation(self, scale, 0);
}

- (CGFloat)velocity {
    return _velocity;
}

@end

@implementation UIRotationGestureRecognizer

- (NSInteger)gu_kind {
    return 5;
}

- (id)init {
    self = [super init];
    if (!self) {
        return nil;
    }
    _rotation = 0;
    _velocity = 0;
    return self;
}

- (CGFloat)rotation {
    return _rotation;
}

- (void)setRotation:(CGFloat)rotation {
    _rotation = rotation;
    IOSGuestGestureSetScaleRotation(self, 1, rotation);
}

- (CGFloat)velocity {
    return _velocity;
}

@end

@implementation UIHoverGestureRecognizer

- (NSInteger)gu_kind {
    return 7;
}

@end

@implementation UITextInputStringTokenizer
@end

// --- UITextPosition / UITextRange -----------------------------

@implementation UITextPosition

+ (id)positionWithOffset:(NSInteger)offset {
    UITextPosition *position = [[UITextPosition alloc] init];
    position->_offset = offset;
    return position;
}

- (NSInteger)offset {
    return _offset;
}

@end

@implementation UITextRange

+ (id)rangeWithStart:(UITextPosition *)start end:(UITextPosition *)end {
    UITextRange *range = [[UITextRange alloc] init];
    range->_start = start;
    range->_end = end;
    return range;
}

- (UITextPosition *)start {
    return _start;
}

- (UITextPosition *)end {
    return _end;
}

- (BOOL)isEmpty {
    return !_start || !_end || _start->_offset == _end->_offset;
}

@end

// UITextInput depth: position math over the plain string.
// Offsets are UTF-16 units, matching the guest NSRange
// surface. Directions: forward 0, backward 1, right 2,
// left 3, up 4, down 5 (UITextDirection/UITextLayoutDirection).

static NSInteger gu_text_clamp_offset(NSInteger offset, NSUInteger length) {
    if (offset < 0) {
        return 0;
    }
    if (offset > (NSInteger)length) {
        return (NSInteger)length;
    }
    return offset;
}

static UITextPosition *gu_text_position_from(NSString *text,
                                             UITextPosition *position,
                                             NSInteger direction,
                                             NSInteger offset) {
    NSUInteger length = [text length];
    NSInteger base = position ? [position offset] : 0;
    NSInteger delta = 0;
    if (direction == 0 || direction == 2) {
        delta = offset;
    } else if (direction == 1 || direction == 3) {
        delta = -offset;
    } else if (direction == 4 || direction == 5) {
        // Line motion: move to the same column on the
        // adjacent line, offset lines away.
        NSInteger target = gu_text_clamp_offset(base, length);
        for (NSInteger step = 0; step < offset; step++) {
            if (direction == 4) {
                NSInteger lineStart = target;
                while (lineStart > 0 &&
                       [text characterAtIndex:(NSUInteger)(lineStart - 1)] != '\n') {
                    lineStart--;
                }
                if (lineStart == 0) {
                    target = 0;
                    break;
                }
                NSInteger column = target - lineStart;
                NSInteger prevEnd = lineStart - 1;
                NSInteger prevStart = prevEnd;
                while (prevStart > 0 &&
                       [text characterAtIndex:(NSUInteger)(prevStart - 1)] != '\n') {
                    prevStart--;
                }
                NSInteger prevLength = prevEnd - prevStart;
                target = prevStart + (column < prevLength ? column : prevLength);
            } else {
                NSInteger lineEnd = target;
                while (lineEnd < (NSInteger)length &&
                       [text characterAtIndex:(NSUInteger)lineEnd] != '\n') {
                    lineEnd++;
                }
                if (lineEnd >= (NSInteger)length) {
                    target = (NSInteger)length;
                    break;
                }
                NSInteger lineStart = target;
                while (lineStart > 0 &&
                       [text characterAtIndex:(NSUInteger)(lineStart - 1)] != '\n') {
                    lineStart--;
                }
                NSInteger column = target - lineStart;
                NSInteger nextStart = lineEnd + 1;
                NSInteger nextEnd = nextStart;
                while (nextEnd < (NSInteger)length &&
                       [text characterAtIndex:(NSUInteger)nextEnd] != '\n') {
                    nextEnd++;
                }
                NSInteger nextLength = nextEnd - nextStart;
                target = nextStart + (column < nextLength ? column : nextLength);
            }
        }
        return [UITextPosition positionWithOffset:target];
    }
    return [UITextPosition
        positionWithOffset:gu_text_clamp_offset(base + delta, length)];
}

static NSRange gu_text_range_from(UITextRange *range, NSUInteger length) {
    if (!range) {
        return NSMakeRange(0, 0);
    }
    NSInteger start = [[range start] offset];
    NSInteger end = [[range end] offset];
    if (end < start) {
        NSInteger swap = start;
        start = end;
        end = swap;
    }
    start = gu_text_clamp_offset(start, length);
    end = gu_text_clamp_offset(end, length);
    return NSMakeRange((NSUInteger)start, (NSUInteger)(end - start));
}

// --- UITextField ----------------------------------------------

@implementation UITextField

- (id)initWithFrame:(CGRect)frame {
    self = [super initWithFrame:frame];
    if (!self) {
        return nil;
    }
    _text = [NSMutableString string];
    _font = [UIFont systemFontOfSize:17];
    _textColor = [UIColor blackColor];
    _textAlignment = NSTextAlignmentNatural;
    _borderStyle = UITextBorderStyleNone;
    _editing = NO;
    _secureTextEntry = NO;
    _keyboardType = UIKeyboardTypeDefault;
    _returnKeyType = UIReturnKeyDefault;
    _autocapitalizationType = UITextAutocapitalizationTypeSentences;
    _autocorrectionType = UITextAutocorrectionTypeDefault;
    _spellCheckingType = UITextSpellCheckingTypeDefault;
    _keyboardAppearance = UIKeyboardAppearanceDefault;
    _clearButtonMode = UITextFieldViewModeNever;
    _clearsOnBeginEditing = NO;
    _adjustsFontSizeToFitWidth = NO;
    _minimumFontSize = 0;
    _enablesReturnKeyAutomatically = NO;
    _selectedRange = NSMakeRange(0, 0);
    _leftViewMode = UITextFieldViewModeNever;
    _rightViewMode = UITextFieldViewModeNever;
    return self;
}

- (void)gu_bridgePropsA {
    IOSGuestTextFieldSetPropsA(self, _textAlignment, _borderStyle,
                               _secureTextEntry ? 1 : 0, _keyboardType,
                               _returnKeyType, _clearButtonMode,
                               _clearsOnBeginEditing ? 1 : 0);
}

- (void)gu_bridgePropsB {
    IOSGuestTextFieldSetPropsB(self, _autocapitalizationType,
                               _autocorrectionType, _spellCheckingType,
                               _adjustsFontSizeToFitWidth ? 1 : 0,
                               _enablesReturnKeyAutomatically ? 1 : 0,
                               _keyboardAppearance, _minimumFontSize);
}

- (void)gu_bridgeText {
    IOSGuestTextFieldSetText(self, [_text UTF8String]);
}

- (void)gu_bridgeRange {
    NSUInteger location = gu_chars_for_utf16(_text, _selectedRange.location);
    NSUInteger length = gu_chars_for_utf16(_text, _selectedRange.location + _selectedRange.length) - location;
    IOSGuestTextSetSelectedRange(self, (NSInteger)location, (NSInteger)length, 0);
}

- (NSString *)text {
    return _text;
}

- (void)setText:(NSString *)text {
    _text = gu_copy_string(text);
    _selectedRange = NSMakeRange([_text length], 0);
    [self gu_bridgeText];
    [self gu_bridgeRange];
    [self setNeedsDisplay];
}

- (NSString *)placeholder {
    return _placeholder;
}

- (void)setPlaceholder:(NSString *)placeholder {
    _placeholder = placeholder;
    IOSGuestTextFieldSetPlaceholder(self, placeholder ? [placeholder UTF8String] : "",
                                    placeholder ? 1 : 0);
    [self setNeedsDisplay];
}

- (UIFont *)font {
    return _font;
}

- (void)setFont:(UIFont *)font {
    _font = font ? font : [UIFont systemFontOfSize:17];
    double size, weight;
    NSInteger italic, mono;
    gu_font_parts(_font, &size, &weight, &italic, &mono);
    IOSGuestTextFieldSetFont(self, size, weight, italic, mono);
    [self invalidateIntrinsicContentSize];
    [self setNeedsDisplay];
}

- (UIColor *)textColor {
    return _textColor;
}

- (void)setTextColor:(UIColor *)color {
    _textColor = color;
    double r, g, b, a;
    NSInteger has;
    gu_color_parts(color, &r, &g, &b, &a, &has);
    IOSGuestTextFieldSetTextColor(self, r, g, b, a, has);
    [self setNeedsDisplay];
}

- (NSInteger)textAlignment {
    return _textAlignment;
}

- (void)setTextAlignment:(NSInteger)alignment {
    _textAlignment = alignment;
    [self gu_bridgePropsA];
    [self setNeedsDisplay];
}

- (NSInteger)borderStyle {
    return _borderStyle;
}

- (void)setBorderStyle:(NSInteger)style {
    _borderStyle = style;
    [self gu_bridgePropsA];
    [self invalidateIntrinsicContentSize];
    [self setNeedsDisplay];
}

- (id)delegate {
    return _delegate;
}

- (void)setDelegate:(id)delegate {
    _delegate = delegate;
    IOSGuestTextSetDelegate(self, delegate, 0);
}

- (BOOL)isEditing {
    return _editing;
}

- (BOOL)isSecureTextEntry {
    return _secureTextEntry;
}

- (void)setSecureTextEntry:(BOOL)secure {
    _secureTextEntry = secure;
    [self gu_bridgePropsA];
    [self setNeedsDisplay];
}

- (NSInteger)keyboardType {
    return _keyboardType;
}

- (void)setKeyboardType:(NSInteger)type {
    _keyboardType = type;
    [self gu_bridgePropsA];
}

- (NSInteger)returnKeyType {
    return _returnKeyType;
}

- (void)setReturnKeyType:(NSInteger)type {
    _returnKeyType = type;
    [self gu_bridgePropsA];
}

- (NSInteger)autocapitalizationType {
    return _autocapitalizationType;
}

- (void)setAutocapitalizationType:(NSInteger)type {
    _autocapitalizationType = type;
    [self gu_bridgePropsB];
}

- (NSInteger)autocorrectionType {
    return _autocorrectionType;
}

- (void)setAutocorrectionType:(NSInteger)type {
    _autocorrectionType = type;
    [self gu_bridgePropsB];
}

- (NSInteger)spellCheckingType {
    return _spellCheckingType;
}

- (void)setSpellCheckingType:(NSInteger)type {
    _spellCheckingType = type;
    [self gu_bridgePropsB];
}

- (NSInteger)keyboardAppearance {
    return _keyboardAppearance;
}

- (void)setKeyboardAppearance:(NSInteger)appearance {
    _keyboardAppearance = appearance;
    [self gu_bridgePropsB];
}

- (NSInteger)clearButtonMode {
    return _clearButtonMode;
}

- (void)setClearButtonMode:(NSInteger)mode {
    _clearButtonMode = mode;
    [self gu_bridgePropsA];
    [self setNeedsDisplay];
}

- (BOOL)clearsOnBeginEditing {
    return _clearsOnBeginEditing;
}

- (void)setClearsOnBeginEditing:(BOOL)clears {
    _clearsOnBeginEditing = clears;
    [self gu_bridgePropsA];
}

- (BOOL)adjustsFontSizeToFitWidth {
    return _adjustsFontSizeToFitWidth;
}

- (void)setAdjustsFontSizeToFitWidth:(BOOL)adjusts {
    _adjustsFontSizeToFitWidth = adjusts;
    [self gu_bridgePropsB];
    [self setNeedsDisplay];
}

- (CGFloat)minimumFontSize {
    return _minimumFontSize;
}

- (void)setMinimumFontSize:(CGFloat)size {
    _minimumFontSize = size;
    [self gu_bridgePropsB];
}

- (BOOL)enablesReturnKeyAutomatically {
    return _enablesReturnKeyAutomatically;
}

- (void)setEnablesReturnKeyAutomatically:(BOOL)enables {
    _enablesReturnKeyAutomatically = enables;
    [self gu_bridgePropsB];
}

- (NSRange)selectedRange {
    return _selectedRange;
}

- (void)setSelectedRange:(NSRange)range {
    _selectedRange = gu_clamp_range(range, [_text length]);
    [self gu_bridgeRange];
    [self setNeedsDisplay];
}

- (UITextRange *)selectedTextRange {
    return [UITextRange rangeWithStart:[UITextPosition positionWithOffset:(NSInteger)_selectedRange.location]
                                   end:[UITextPosition positionWithOffset:(NSInteger)(_selectedRange.location + _selectedRange.length)]];
}

- (void)setSelectedTextRange:(UITextRange *)range {
    if (!range) {
        return;
    }
    NSInteger start = [[range start] offset];
    NSInteger end = [[range end] offset];
    if (end < start) {
        NSInteger swap = start;
        start = end;
        end = swap;
    }
    [self setSelectedRange:NSMakeRange((NSUInteger)start, (NSUInteger)(end - start))];
}


- (UITextPosition *)beginningOfDocument {
    return [UITextPosition positionWithOffset:0];
}

- (UITextPosition *)endOfDocument {
    return [UITextPosition positionWithOffset:(NSInteger)[_text length]];
}

- (UITextPosition *)positionFromPosition:(UITextPosition *)position
                                  offset:(NSInteger)offset {
    return gu_text_position_from(_text, position, 0, offset);
}

- (UITextPosition *)positionFromPosition:(UITextPosition *)position
                             inDirection:(NSInteger)direction
                                  offset:(NSInteger)offset {
    return gu_text_position_from(_text, position, direction, offset);
}

- (NSInteger)comparePosition:(UITextPosition *)position
                  toPosition:(UITextPosition *)other {
    NSInteger a = position ? [position offset] : 0;
    NSInteger b = other ? [other offset] : 0;
    if (a < b) {
        return -1;
    }
    if (a > b) {
        return 1;
    }
    return 0;
}

- (NSInteger)offsetFromPosition:(UITextPosition *)from
                     toPosition:(UITextPosition *)to {
    NSInteger a = from ? [from offset] : 0;
    NSInteger b = to ? [to offset] : 0;
    return b - a;
}

- (UITextPosition *)positionWithinRange:(UITextRange *)range
                    farthestInDirection:(NSInteger)direction {
    if (!range) {
        return nil;
    }
    if (direction == 1 || direction == 3 || direction == 4) {
        return [range start];
    }
    return [range end];
}

- (UITextRange *)characterRangeByExtendingPosition:(UITextPosition *)position
                                       inDirection:(NSInteger)direction {
    if (!position) {
        return nil;
    }
    UITextPosition *other =
        gu_text_position_from(_text, position, direction, 1);
    NSInteger a = [position offset];
    NSInteger b = [other offset];
    if (a == b) {
        return [UITextRange rangeWithStart:position end:position];
    }
    if (b < a) {
        return [UITextRange rangeWithStart:other end:position];
    }
    return [UITextRange rangeWithStart:position end:other];
}

- (NSString *)textInRange:(UITextRange *)range {
    if (!range) {
        return nil;
    }
    NSRange clamped = gu_text_range_from(range, [_text length]);
    return [_text substringWithRange:clamped];
}

- (void)replaceRange:(UITextRange *)range withText:(NSString *)text {
    if (!range || !text) {
        return;
    }
    NSRange clamped = gu_text_range_from(range, [_text length]);
    if (![self gu_shouldChangeRange:clamped replacement:text]) {
        return;
    }
    _selectedRange = clamped;
    [self gu_applyChange:text];
}

- (UITextRange *)markedTextRange {
    if (!_hasMarkedText) {
        return nil;
    }
    return [UITextRange
        rangeWithStart:[UITextPosition
                           positionWithOffset:(NSInteger)_markedRange.location]
                   end:[UITextPosition
                           positionWithOffset:(NSInteger)(_markedRange.location +
                                                          _markedRange.length)]];
}

- (void)setMarkedText:(NSString *)markedText
        selectedRange:(NSRange)selectedRange {
    if (!markedText) {
        markedText = @"";
    }
    NSRange replace = _hasMarkedText
        ? gu_clamp_range(_markedRange, [_text length])
        : gu_clamp_range(_selectedRange, [_text length]);
    [_text replaceCharactersInRange:replace withString:markedText];
    _markedRange = NSMakeRange(replace.location, [markedText length]);
    _hasMarkedText = YES;
    NSRange selection = NSMakeRange(
        _markedRange.location + selectedRange.location, selectedRange.length);
    _selectedRange = gu_clamp_range(selection, [_text length]);
    [self gu_bridgeText];
    [self gu_bridgeRange];
    [self setNeedsDisplay];
}

- (void)unmarkText {
    _hasMarkedText = NO;
    _markedRange = NSMakeRange(0, 0);
}

- (id)tokenizer {
    return [[UITextInputStringTokenizer alloc] init];
}

- (void)scrollRangeToVisible:(NSRange)range {
    NSRange clamped = gu_clamp_range(range, [_text length]);
    _selectedRange = clamped;
    [self gu_bridgeRange];
    IOSGuestTextScrollToSelection(self);
    [self setNeedsDisplay];
}

- (UIView *)leftView {
    return _leftView;
}

- (void)setLeftView:(UIView *)view {
    _leftView = view;
    IOSGuestTextFieldSetSideView(self, 0, view, _leftViewMode);
    [self setNeedsDisplay];
}

- (NSInteger)leftViewMode {
    return _leftViewMode;
}

- (void)setLeftViewMode:(NSInteger)mode {
    _leftViewMode = mode;
    IOSGuestTextFieldSetSideView(self, 0, _leftView, mode);
    [self setNeedsDisplay];
}

- (UIView *)rightView {
    return _rightView;
}

- (void)setRightView:(UIView *)view {
    _rightView = view;
    IOSGuestTextFieldSetSideView(self, 1, view, _rightViewMode);
    [self setNeedsDisplay];
}

- (NSInteger)rightViewMode {
    return _rightViewMode;
}

- (void)setRightViewMode:(NSInteger)mode {
    _rightViewMode = mode;
    IOSGuestTextFieldSetSideView(self, 1, _rightView, mode);
    [self setNeedsDisplay];
}

- (UIView *)inputView {
    return _inputView;
}

- (void)setInputView:(UIView *)view {
    _inputView = view;
}

- (UIView *)inputAccessoryView {
    return _inputAccessoryView;
}

- (void)setInputAccessoryView:(UIView *)view {
    _inputAccessoryView = view;
    IOSGuestTextSetAccessory(self, view, 0);
}

- (id)attributedText {
    return _attributedText;
}

- (void)setAttributedText:(id)text {
    _attributedText = text;
    if ([text respondsToSelector:@selector(string)]) {
        [self setText:[text string]];
    }
}

- (id)attributedPlaceholder {
    return _attributedPlaceholder;
}

- (void)setAttributedPlaceholder:(id)text {
    _attributedPlaceholder = text;
    if ([text respondsToSelector:@selector(string)]) {
        [self setPlaceholder:[text string]];
    }
}

- (NSDictionary *)typingAttributes {
    return _typingAttributes;
}

- (void)setTypingAttributes:(NSDictionary *)attributes {
    _typingAttributes = attributes;
}

- (NSString *)textContentType {
    return _textContentType;
}

- (void)setTextContentType:(NSString *)type {
    _textContentType = type;
}

- (BOOL)canBecomeFirstResponder {
    return YES;
}

- (BOOL)becomeFirstResponder {
    return IOSGuestTextBecomeFirstResponder(self) != 0;
}

- (BOOL)resignFirstResponder {
    return IOSGuestTextResignFirstResponder(self) != 0;
}

- (BOOL)gu_shouldChangeRange:(NSRange)range replacement:(NSString *)replacement {
    if (_delegate &&
        [_delegate respondsToSelector:@selector(textField:shouldChangeCharactersInRange:replacementString:)]) {
        return [_delegate textField:self shouldChangeCharactersInRange:range replacementString:replacement];
    }
    return YES;
}

- (void)gu_applyChange:(NSString *)replacement {
    NSRange range = gu_clamp_range(_selectedRange, [_text length]);
    [_text replaceCharactersInRange:range withString:replacement];
    _selectedRange = NSMakeRange(range.location + [replacement length], 0);
    [self gu_bridgeText];
    [self gu_bridgeRange];
    [self setNeedsDisplay];
    [self sendActionsForControlEvents:UIControlEventEditingChanged];
    if (_delegate && [_delegate respondsToSelector:@selector(textFieldDidChangeSelection:)]) {
        [_delegate textFieldDidChangeSelection:self];
    }
}

- (void)insertText:(NSString *)text {
    if (!text) {
        return;
    }
    if ([text isEqualToString:@"\n"]) {
        if (_delegate && [_delegate respondsToSelector:@selector(textFieldShouldReturn:)]) {
            [_delegate textFieldShouldReturn:self];
        }
        return;
    }
    if (![self gu_shouldChangeRange:_selectedRange replacement:text]) {
        return;
    }
    [self gu_applyChange:text];
}

- (void)deleteBackward {
    NSRange range = _selectedRange;
    if (range.length == 0) {
        if (range.location == 0) {
            return;
        }
        range = NSMakeRange(range.location - 1, 1);
    }
    if (![self gu_shouldChangeRange:range replacement:@""]) {
        return;
    }
    _selectedRange = range;
    [self gu_applyChange:@""];
}

- (BOOL)hasText {
    return [_text length] > 0;
}

- (CGRect)textRectForBounds:(CGRect)bounds {
    CGFloat inset = _borderStyle == UITextBorderStyleRoundedRect ? 8 : 0;
    return CGRectMake(bounds.origin.x + inset, bounds.origin.y,
                      bounds.size.width - inset * 2, bounds.size.height);
}

- (CGRect)editingRectForBounds:(CGRect)bounds {
    return [self textRectForBounds:bounds];
}

- (CGRect)placeholderRectForBounds:(CGRect)bounds {
    return [self textRectForBounds:bounds];
}

- (CGRect)leftViewRectForBounds:(CGRect)bounds {
    CGSize size = _leftView ? [_leftView frame].size : CGSizeMake(0, 0);
    return CGRectMake(bounds.origin.x, bounds.origin.y + (bounds.size.height - size.height) / 2,
                      size.width, size.height);
}

- (CGRect)rightViewRectForBounds:(CGRect)bounds {
    CGSize size = _rightView ? [_rightView frame].size : CGSizeMake(0, 0);
    return CGRectMake(bounds.origin.x + bounds.size.width - size.width,
                      bounds.origin.y + (bounds.size.height - size.height) / 2,
                      size.width, size.height);
}

- (CGRect)clearButtonRectForBounds:(CGRect)bounds {
    return CGRectMake(bounds.origin.x + bounds.size.width - 24,
                      bounds.origin.y + (bounds.size.height - 16) / 2, 16, 16);
}

- (CGSize)intrinsicContentSize {
    CGFloat height = _borderStyle == UITextBorderStyleRoundedRect
        ? 34 : [_font lineHeight] + 12;
    return CGSizeMake(-1, height);
}

- (CGSize)sizeThatFits:(CGSize)size {
    CGSize intrinsic = [self intrinsicContentSize];
    return CGSizeMake(size.width, intrinsic.height);
}

- (void)gu_syncText:(NSString *)text rangeLocation:(NSInteger)location
        rangeLength:(NSInteger)length editing:(NSInteger)editing {
    _text = gu_copy_string(text);
    NSUInteger start = gu_utf16_for_chars(_text, (NSUInteger)location);
    NSUInteger end = gu_utf16_for_chars(_text, (NSUInteger)(location + length));
    _selectedRange = NSMakeRange(start, end - start);
    _editing = editing != 0;
}

- (void)gu_syncEditing:(NSInteger)editing {
    _editing = editing != 0;
}

@end

// --- UITextView -----------------------------------------------

@implementation UITextView

- (id)initWithFrame:(CGRect)frame {
    self = [super initWithFrame:frame];
    if (!self) {
        return nil;
    }
    _text = [NSMutableString string];
    _font = [UIFont systemFontOfSize:12];
    _textColor = [UIColor blackColor];
    _textAlignment = NSTextAlignmentNatural;
    _editable = YES;
    _selectable = YES;
    _selectedRange = NSMakeRange(0, 0);
    _textContainerInset = UIEdgeInsetsMake(8, 0, 8, 0);
    _dataDetectorTypes = UIDataDetectorTypeNone;
    _clearsOnInsertion = NO;
    _allowsEditingTextAttributes = NO;
    _keyboardType = UIKeyboardTypeDefault;
    _returnKeyType = UIReturnKeyDefault;
    _autocapitalizationType = UITextAutocapitalizationTypeSentences;
    _autocorrectionType = UITextAutocorrectionTypeDefault;
    _spellCheckingType = UITextSpellCheckingTypeDefault;
    _secureTextEntry = NO;
    _enablesReturnKeyAutomatically = NO;
    return self;
}

- (id)initWithFrame:(CGRect)frame textContainer:(id)container {
    return [self initWithFrame:frame];
}

- (void)gu_bridgeProps {
    IOSGuestTextViewSetProps(self, _textAlignment, _editable ? 1 : 0,
                             _selectable ? 1 : 0, (NSInteger)_dataDetectorTypes,
                             _clearsOnInsertion ? 1 : 0,
                             _allowsEditingTextAttributes ? 1 : 0,
                             _textContainerInset.top, _textContainerInset.left,
                             _textContainerInset.bottom, _textContainerInset.right);
}

- (void)gu_bridgeKeyboardProps {
    IOSGuestTextViewSetKeyboardProps(self, _keyboardType, _returnKeyType,
                                     _autocapitalizationType,
                                     _autocorrectionType, _spellCheckingType,
                                     _secureTextEntry ? 1 : 0,
                                     _enablesReturnKeyAutomatically ? 1 : 0);
}

- (void)gu_bridgeText {
    IOSGuestTextViewSetText(self, [_text UTF8String]);
}

- (void)gu_bridgeRange {
    NSUInteger location = gu_chars_for_utf16(_text, _selectedRange.location);
    NSUInteger length = gu_chars_for_utf16(_text, _selectedRange.location + _selectedRange.length) - location;
    IOSGuestTextSetSelectedRange(self, (NSInteger)location, (NSInteger)length, 1);
}

- (CGFloat)gu_textHeight {
    CGFloat width = [self frame].size.width;
    if (width <= 0) {
        width = 200;
    }
    width -= _textContainerInset.left + _textContainerInset.right;
    if (width < 1) {
        width = 1;
    }
    CGSize measured = gu_measure_wrapped(_font, _text, width, 0);
    return measured.height;
}

- (void)gu_updateContentSize {
    CGFloat height = [self gu_textHeight] + _textContainerInset.top + _textContainerInset.bottom;
    CGFloat width = [self frame].size.width;
    _contentSize = CGSizeMake(width, height);
    _explicitContentSize = YES;
    IOSGuestScrollSetContentSize(self, width, height);
}

- (NSString *)text {
    return _text;
}

- (void)setText:(NSString *)text {
    _text = gu_copy_string(text);
    _selectedRange = NSMakeRange([_text length], 0);
    [self gu_bridgeText];
    [self gu_bridgeRange];
    [self gu_updateContentSize];
    [self setNeedsDisplay];
}

- (UIFont *)font {
    return _font;
}

- (void)setFont:(UIFont *)font {
    _font = font ? font : [UIFont systemFontOfSize:12];
    double size, weight;
    NSInteger italic, mono;
    gu_font_parts(_font, &size, &weight, &italic, &mono);
    IOSGuestTextViewSetFont(self, size, weight, italic, mono);
    [self gu_updateContentSize];
    [self invalidateIntrinsicContentSize];
    [self setNeedsDisplay];
}

- (UIColor *)textColor {
    return _textColor;
}

- (void)setTextColor:(UIColor *)color {
    _textColor = color;
    double r, g, b, a;
    NSInteger has;
    gu_color_parts(color, &r, &g, &b, &a, &has);
    IOSGuestTextViewSetTextColor(self, r, g, b, a, has);
    [self setNeedsDisplay];
}

- (NSInteger)textAlignment {
    return _textAlignment;
}

- (void)setTextAlignment:(NSInteger)alignment {
    _textAlignment = alignment;
    [self gu_bridgeProps];
    [self setNeedsDisplay];
}

- (id)delegate {
    return _delegate;
}

- (void)setDelegate:(id)delegate {
    [super setDelegate:delegate];
    IOSGuestTextSetDelegate(self, delegate, 1);
}

- (BOOL)isEditable {
    return _editable;
}

- (void)setEditable:(BOOL)editable {
    _editable = editable;
    [self gu_bridgeProps];
}

- (BOOL)isSelectable {
    return _selectable;
}

- (void)setSelectable:(BOOL)selectable {
    _selectable = selectable;
    [self gu_bridgeProps];
}

- (NSRange)selectedRange {
    return _selectedRange;
}

- (void)setSelectedRange:(NSRange)range {
    _selectedRange = gu_clamp_range(range, [_text length]);
    [self gu_bridgeRange];
    [self setNeedsDisplay];
}

- (UITextRange *)selectedTextRange {
    return [UITextRange rangeWithStart:[UITextPosition positionWithOffset:(NSInteger)_selectedRange.location]
                                   end:[UITextPosition positionWithOffset:(NSInteger)(_selectedRange.location + _selectedRange.length)]];
}

- (void)setSelectedTextRange:(UITextRange *)range {
    if (!range) {
        return;
    }
    NSInteger start = [[range start] offset];
    NSInteger end = [[range end] offset];
    if (end < start) {
        NSInteger swap = start;
        start = end;
        end = swap;
    }
    [self setSelectedRange:NSMakeRange((NSUInteger)start, (NSUInteger)(end - start))];
}


- (UITextPosition *)beginningOfDocument {
    return [UITextPosition positionWithOffset:0];
}

- (UITextPosition *)endOfDocument {
    return [UITextPosition positionWithOffset:(NSInteger)[_text length]];
}

- (UITextPosition *)positionFromPosition:(UITextPosition *)position
                                  offset:(NSInteger)offset {
    return gu_text_position_from(_text, position, 0, offset);
}

- (UITextPosition *)positionFromPosition:(UITextPosition *)position
                             inDirection:(NSInteger)direction
                                  offset:(NSInteger)offset {
    return gu_text_position_from(_text, position, direction, offset);
}

- (NSInteger)comparePosition:(UITextPosition *)position
                  toPosition:(UITextPosition *)other {
    NSInteger a = position ? [position offset] : 0;
    NSInteger b = other ? [other offset] : 0;
    if (a < b) {
        return -1;
    }
    if (a > b) {
        return 1;
    }
    return 0;
}

- (NSInteger)offsetFromPosition:(UITextPosition *)from
                     toPosition:(UITextPosition *)to {
    NSInteger a = from ? [from offset] : 0;
    NSInteger b = to ? [to offset] : 0;
    return b - a;
}

- (UITextPosition *)positionWithinRange:(UITextRange *)range
                    farthestInDirection:(NSInteger)direction {
    if (!range) {
        return nil;
    }
    if (direction == 1 || direction == 3 || direction == 4) {
        return [range start];
    }
    return [range end];
}

- (UITextRange *)characterRangeByExtendingPosition:(UITextPosition *)position
                                       inDirection:(NSInteger)direction {
    if (!position) {
        return nil;
    }
    UITextPosition *other =
        gu_text_position_from(_text, position, direction, 1);
    NSInteger a = [position offset];
    NSInteger b = [other offset];
    if (a == b) {
        return [UITextRange rangeWithStart:position end:position];
    }
    if (b < a) {
        return [UITextRange rangeWithStart:other end:position];
    }
    return [UITextRange rangeWithStart:position end:other];
}

- (NSString *)textInRange:(UITextRange *)range {
    if (!range) {
        return nil;
    }
    NSRange clamped = gu_text_range_from(range, [_text length]);
    return [_text substringWithRange:clamped];
}

- (void)replaceRange:(UITextRange *)range withText:(NSString *)text {
    if (!range || !text) {
        return;
    }
    NSRange clamped = gu_text_range_from(range, [_text length]);
    if (![self gu_shouldChangeRange:clamped replacement:text]) {
        return;
    }
    _selectedRange = clamped;
    [self gu_applyChange:text];
}

- (UITextRange *)markedTextRange {
    if (!_hasMarkedText) {
        return nil;
    }
    return [UITextRange
        rangeWithStart:[UITextPosition
                           positionWithOffset:(NSInteger)_markedRange.location]
                   end:[UITextPosition
                           positionWithOffset:(NSInteger)(_markedRange.location +
                                                          _markedRange.length)]];
}

- (void)setMarkedText:(NSString *)markedText
        selectedRange:(NSRange)selectedRange {
    if (!markedText) {
        markedText = @"";
    }
    NSRange replace = _hasMarkedText
        ? gu_clamp_range(_markedRange, [_text length])
        : gu_clamp_range(_selectedRange, [_text length]);
    [_text replaceCharactersInRange:replace withString:markedText];
    _markedRange = NSMakeRange(replace.location, [markedText length]);
    _hasMarkedText = YES;
    NSRange selection = NSMakeRange(
        _markedRange.location + selectedRange.location, selectedRange.length);
    _selectedRange = gu_clamp_range(selection, [_text length]);
    [self gu_bridgeText];
    [self gu_bridgeRange];
    [self setNeedsDisplay];
}

- (void)unmarkText {
    _hasMarkedText = NO;
    _markedRange = NSMakeRange(0, 0);
}

- (id)tokenizer {
    return [[UITextInputStringTokenizer alloc] init];
}


- (UIEdgeInsets)textContainerInset {
    return _textContainerInset;
}

- (void)setTextContainerInset:(UIEdgeInsets)inset {
    _textContainerInset = inset;
    [self gu_bridgeProps];
    [self gu_updateContentSize];
    [self setNeedsDisplay];
}

- (NSUInteger)dataDetectorTypes {
    return _dataDetectorTypes;
}

- (void)setDataDetectorTypes:(NSUInteger)types {
    _dataDetectorTypes = types;
    [self gu_bridgeProps];
}

- (BOOL)clearsOnInsertion {
    return _clearsOnInsertion;
}

- (void)setClearsOnInsertion:(BOOL)clears {
    _clearsOnInsertion = clears;
    [self gu_bridgeProps];
}

- (BOOL)allowsEditingTextAttributes {
    return _allowsEditingTextAttributes;
}

- (void)setAllowsEditingTextAttributes:(BOOL)allows {
    _allowsEditingTextAttributes = allows;
    [self gu_bridgeProps];
}

- (NSDictionary *)typingAttributes {
    return _typingAttributes;
}

- (void)setTypingAttributes:(NSDictionary *)attributes {
    _typingAttributes = attributes;
}

- (NSDictionary *)linkTextAttributes {
    return _linkTextAttributes;
}

- (void)setLinkTextAttributes:(NSDictionary *)attributes {
    _linkTextAttributes = attributes;
}

- (id)attributedText {
    return _attributedText;
}

- (void)setAttributedText:(id)text {
    _attributedText = text;
    if ([text respondsToSelector:@selector(string)]) {
        [self setText:[text string]];
    }
}

- (NSInteger)keyboardType {
    return _keyboardType;
}

- (void)setKeyboardType:(NSInteger)type {
    _keyboardType = type;
    [self gu_bridgeKeyboardProps];
}

- (NSInteger)returnKeyType {
    return _returnKeyType;
}

- (void)setReturnKeyType:(NSInteger)type {
    _returnKeyType = type;
    [self gu_bridgeKeyboardProps];
}

- (NSInteger)autocapitalizationType {
    return _autocapitalizationType;
}

- (void)setAutocapitalizationType:(NSInteger)type {
    _autocapitalizationType = type;
    [self gu_bridgeKeyboardProps];
}

- (NSInteger)autocorrectionType {
    return _autocorrectionType;
}

- (void)setAutocorrectionType:(NSInteger)type {
    _autocorrectionType = type;
    [self gu_bridgeKeyboardProps];
}

- (NSInteger)spellCheckingType {
    return _spellCheckingType;
}

- (void)setSpellCheckingType:(NSInteger)type {
    _spellCheckingType = type;
    [self gu_bridgeKeyboardProps];
}

- (BOOL)isSecureTextEntry {
    return _secureTextEntry;
}

- (void)setSecureTextEntry:(BOOL)secure {
    _secureTextEntry = secure;
    [self gu_bridgeKeyboardProps];
}

- (BOOL)enablesReturnKeyAutomatically {
    return _enablesReturnKeyAutomatically;
}

- (void)setEnablesReturnKeyAutomatically:(BOOL)enables {
    _enablesReturnKeyAutomatically = enables;
    [self gu_bridgeKeyboardProps];
}

- (UIView *)inputView {
    return _inputView;
}

- (void)setInputView:(UIView *)view {
    _inputView = view;
}

- (UIView *)inputAccessoryView {
    return _inputAccessoryView;
}

- (void)setInputAccessoryView:(UIView *)view {
    _inputAccessoryView = view;
    IOSGuestTextSetAccessory(self, view, 1);
}

- (NSString *)textContentType {
    return _textContentType;
}

- (void)setTextContentType:(NSString *)type {
    _textContentType = type;
}

- (id)textStorage {
    return nil;
}

- (id)layoutManager {
    return nil;
}

- (id)textContainer {
    return nil;
}

- (id)textLayoutManager {
    return nil;
}

- (id)textContentStorage {
    return nil;
}

- (BOOL)canBecomeFirstResponder {
    return _editable;
}

- (BOOL)becomeFirstResponder {
    return IOSGuestTextBecomeFirstResponder(self) != 0;
}

- (BOOL)resignFirstResponder {
    return IOSGuestTextResignFirstResponder(self) != 0;
}

- (BOOL)gu_shouldChangeRange:(NSRange)range replacement:(NSString *)replacement {
    if (_delegate &&
        [_delegate respondsToSelector:@selector(textView:shouldChangeTextInRange:replacementText:)]) {
        return [_delegate textView:self shouldChangeTextInRange:range replacementText:replacement];
    }
    return YES;
}

- (void)gu_applyChange:(NSString *)replacement {
    NSRange range = gu_clamp_range(_selectedRange, [_text length]);
    [_text replaceCharactersInRange:range withString:replacement];
    _selectedRange = NSMakeRange(range.location + [replacement length], 0);
    [self gu_bridgeText];
    [self gu_bridgeRange];
    [self gu_updateContentSize];
    [self scrollRangeToVisible:_selectedRange];
    [self setNeedsDisplay];
    if (_delegate && [_delegate respondsToSelector:@selector(textViewDidChange:)]) {
        [_delegate textViewDidChange:self];
    }
}

- (void)insertText:(NSString *)text {
    if (!text || !_editable) {
        return;
    }
    if (![self gu_shouldChangeRange:_selectedRange replacement:text]) {
        return;
    }
    [self gu_applyChange:text];
}

- (void)deleteBackward {
    if (!_editable) {
        return;
    }
    NSRange range = _selectedRange;
    if (range.length == 0) {
        if (range.location == 0) {
            return;
        }
        range = NSMakeRange(range.location - 1, 1);
    }
    if (![self gu_shouldChangeRange:range replacement:@""]) {
        return;
    }
    _selectedRange = range;
    [self gu_applyChange:@""];
}

- (BOOL)hasText {
    return [_text length] > 0;
}

- (void)scrollRangeToVisible:(NSRange)range {
    NSRange clamped = gu_clamp_range(range, [_text length]);
    NSString *prefix = [_text substringWithRange:NSMakeRange(0, clamped.location)];
    CGFloat width = [self frame].size.width - _textContainerInset.left - _textContainerInset.right;
    if (width < 1) {
        width = 1;
    }
    CGSize measured = gu_measure_wrapped(_font, prefix, width, 0);
    CGFloat y = measured.height + _textContainerInset.top - [_font lineHeight];
    if (y < 0) {
        y = 0;
    }
    [self scrollRectToVisible:CGRectMake(0, y, [self frame].size.width, [_font lineHeight]) animated:NO];
    IOSGuestTextScrollToSelection(self);
}

- (CGSize)intrinsicContentSize {
    CGFloat height = [self gu_textHeight] + _textContainerInset.top + _textContainerInset.bottom;
    return CGSizeMake(-1, height);
}

- (CGSize)sizeThatFits:(CGSize)size {
    CGFloat width = size.width > 0 ? size.width : [self frame].size.width;
    CGFloat textWidth = width - _textContainerInset.left - _textContainerInset.right;
    if (textWidth < 1) {
        textWidth = 1;
    }
    CGSize measured = gu_measure_wrapped(_font, _text, textWidth, 0);
    return CGSizeMake(width, measured.height + _textContainerInset.top + _textContainerInset.bottom);
}

- (void)gu_syncText:(NSString *)text rangeLocation:(NSInteger)location
        rangeLength:(NSInteger)length editing:(NSInteger)editing {
    _text = gu_copy_string(text);
    NSUInteger start = gu_utf16_for_chars(_text, (NSUInteger)location);
    NSUInteger end = gu_utf16_for_chars(_text, (NSUInteger)(location + length));
    _selectedRange = NSMakeRange(start, end - start);
    [self gu_updateContentSize];
}

@end

// --- UIStackView ----------------------------------------------

@implementation UIStackView

- (id)initWithFrame:(CGRect)frame {
    self = [super initWithFrame:frame];
    if (!self) {
        return nil;
    }
    _arrangedSubviews = [NSMutableArray array];
    _axis = UILayoutConstraintAxisHorizontal;
    _spacing = 0;
    _distribution = UIStackViewDistributionFill;
    _alignment = UIStackViewAlignmentFill;
    _baselineRelativeArrangement = NO;
    _layoutMarginsRelativeArrangement = NO;
    _customSpacing = [NSMutableDictionary dictionary];
    return self;
}

- (id)initWithArrangedSubviews:(NSArray *)views {
    self = [self initWithFrame:CGRectMake(0, 0, 0, 0)];
    if (!self) {
        return nil;
    }
    for (NSUInteger viewIndex = 0; viewIndex < [views count]; viewIndex++) {
        [self addArrangedSubview:[views objectAtIndex:viewIndex]];
    }
    return self;
}

- (void)gu_bridgeProps {
    IOSGuestStackSetProps(self, _axis, _spacing, _distribution, _alignment,
                          _baselineRelativeArrangement ? 1 : 0,
                          _layoutMarginsRelativeArrangement ? 1 : 0);
}

- (NSArray *)arrangedSubviews {
    return _arrangedSubviews;
}

- (void)addArrangedSubview:(UIView *)view {
    [self insertArrangedSubview:view atIndex:[_arrangedSubviews count]];
}

- (void)insertArrangedSubview:(UIView *)view atIndex:(NSUInteger)index {
    if (!view) {
        return;
    }
    NSUInteger at = index > [_arrangedSubviews count] ? [_arrangedSubviews count] : index;
    [_arrangedSubviews removeObject:view];
    if (at > [_arrangedSubviews count]) {
        at = [_arrangedSubviews count];
    }
    [_arrangedSubviews insertObject:view atIndex:at];
    [self addSubview:view];
    IOSGuestStackAddArranged(self, view, (NSInteger)at);
    [self layoutSubviews];
}

- (void)removeArrangedSubview:(UIView *)view {
    if (!view) {
        return;
    }
    [_arrangedSubviews removeObject:view];
    IOSGuestStackRemoveArranged(self, view);
    [self layoutSubviews];
}

- (NSInteger)axis {
    return _axis;
}

- (void)setAxis:(NSInteger)axis {
    _axis = axis;
    [self gu_bridgeProps];
    [self layoutSubviews];
}

- (CGFloat)spacing {
    return _spacing;
}

- (void)setSpacing:(CGFloat)spacing {
    _spacing = spacing;
    [self gu_bridgeProps];
    [self layoutSubviews];
}

- (NSInteger)distribution {
    return _distribution;
}

- (void)setDistribution:(NSInteger)distribution {
    _distribution = distribution;
    [self gu_bridgeProps];
    [self layoutSubviews];
}

- (NSInteger)alignment {
    return _alignment;
}

- (void)setAlignment:(NSInteger)alignment {
    _alignment = alignment;
    [self gu_bridgeProps];
    [self layoutSubviews];
}

- (BOOL)isBaselineRelativeArrangement {
    return _baselineRelativeArrangement;
}

- (void)setBaselineRelativeArrangement:(BOOL)baseline {
    _baselineRelativeArrangement = baseline;
    [self gu_bridgeProps];
    [self layoutSubviews];
}

- (BOOL)isLayoutMarginsRelativeArrangement {
    return _layoutMarginsRelativeArrangement;
}

- (void)setLayoutMarginsRelativeArrangement:(BOOL)margins {
    _layoutMarginsRelativeArrangement = margins;
    [self gu_bridgeProps];
    [self layoutSubviews];
}

- (void)setCustomSpacing:(CGFloat)spacing afterView:(UIView *)view {
    if (!view) {
        return;
    }
    [_customSpacing setObject:[NSNumber numberWithDouble:spacing]
                       forKey:[NSNumber numberWithUnsignedLong:(unsigned long)view]];
    IOSGuestStackSetCustomSpacing(self, view, spacing);
    [self layoutSubviews];
}

- (CGFloat)customSpacingAfterView:(UIView *)view {
    NSNumber *custom = [_customSpacing objectForKey:[NSNumber numberWithUnsignedLong:(unsigned long)view]];
    return custom ? [custom doubleValue] : _spacing;
}

- (void)setFrame:(CGRect)frame {
    [super setFrame:frame];
    [self layoutSubviews];
}

- (void)gu_childMetric:(UIView *)child vertical:(BOOL)vertical
                 along:(CGFloat *)along across:(CGFloat *)across
            hasMetric:(BOOL *)hasMetric {
    CGSize intrinsic = [child intrinsicContentSize];
    CGRect frame = [child frame];
    CGFloat intrinsicAlong = vertical ? intrinsic.height : intrinsic.width;
    CGFloat intrinsicAcross = vertical ? intrinsic.width : intrinsic.height;
    *along = intrinsicAlong > 0 ? intrinsicAlong : (vertical ? frame.size.height : frame.size.width);
    *hasMetric = intrinsicAcross > 0;
    *across = intrinsicAcross > 0 ? intrinsicAcross : (vertical ? frame.size.width : frame.size.height);
}

- (CGFloat)gu_baselineOffset:(UIView *)child across:(CGFloat)across last:(BOOL)last {
    UIFont *font = nil;
    if ([child isKindOfClass:[UILabel class]]) {
        font = [(UILabel *)child font];
    } else if ([child isKindOfClass:[UIButton class]]) {
        font = [[(UIButton *)child titleLabel] font];
    } else if ([child isKindOfClass:[UITextField class]]) {
        font = [(UITextField *)child font];
    }
    if (!font) {
        return across;
    }
    return (across - [font lineHeight]) / 2 + [font ascender];
}

- (void)layoutSubviews {
    [super layoutSubviews];
    CGRect synced = IOSGuestViewSyncFrame(self);
    if (synced.size.width > 0 || synced.size.height > 0) {
        if (!gu_rect_equal(synced, _frame)) {
            _frame = synced;
            _boundsOrigin = CGPointMake(0, 0);
        }
    }
    BOOL vertical = _axis == UILayoutConstraintAxisVertical;
    NSMutableArray *visible = [NSMutableArray array];
    for (NSUInteger childIndex = 0; childIndex < [_arrangedSubviews count]; childIndex++) {
        UIView *child = [_arrangedSubviews objectAtIndex:childIndex];
        if (![child isHidden]) {
            [visible addObject:child];
        }
    }
    if ([visible count] == 0) {
        return;
    }
    UIEdgeInsets margins = _layoutMarginsRelativeArrangement
        ? [self layoutMargins] : UIEdgeInsetsMake(0, 0, 0, 0);
    CGFloat availableAlong = (vertical ? _frame.size.height : _frame.size.width) -
        (vertical ? margins.top + margins.bottom : margins.left + margins.right);
    CGFloat availableAcross = (vertical ? _frame.size.width : _frame.size.height) -
        (vertical ? margins.left + margins.right : margins.top + margins.bottom);
    if (availableAlong < 0) {
        availableAlong = 0;
    }
    if (availableAcross < 0) {
        availableAcross = 0;
    }
    NSUInteger count = [visible count];
    CGFloat alongs[256];
    CGFloat acrosses[256];
    BOOL hasMetrics[256];
    if (count > 256) {
        count = 256;
    }
    CGFloat spacingTotal = 0;
    for (NSUInteger index = 0; index < count; index++) {
        UIView *child = [visible objectAtIndex:index];
        [self gu_childMetric:child vertical:vertical along:&alongs[index]
                      across:&acrosses[index] hasMetric:&hasMetrics[index]];
        if (index + 1 < count) {
            spacingTotal += [self customSpacingAfterView:child];
        }
    }
    CGFloat gap = 0;
    if (_distribution == UIStackViewDistributionFillEqually) {
        CGFloat content = availableAlong - spacingTotal;
        if (content < 0) {
            content = 0;
        }
        for (NSUInteger index = 0; index < count; index++) {
            alongs[index] = content / (CGFloat)count;
        }
    } else if (_distribution == UIStackViewDistributionFillProportionally) {
        CGFloat total = 0;
        for (NSUInteger index = 0; index < count; index++) {
            total += alongs[index];
        }
        CGFloat content = availableAlong - spacingTotal;
        if (total > 0 && content > 0) {
            for (NSUInteger index = 0; index < count; index++) {
                alongs[index] = alongs[index] / total * content;
            }
        }
    } else if (_distribution == UIStackViewDistributionEqualSpacing ||
               _distribution == UIStackViewDistributionEqualCentering) {
        CGFloat used = 0;
        for (NSUInteger index = 0; index < count; index++) {
            used += alongs[index];
        }
        if (used > availableAlong && used > 0) {
            for (NSUInteger index = 0; index < count; index++) {
                alongs[index] = alongs[index] / used * availableAlong;
            }
            used = availableAlong;
        }
        if (_distribution == UIStackViewDistributionEqualSpacing && count > 1) {
            gap = (availableAlong - used) / (CGFloat)(count - 1);
            if (gap < 0) {
                gap = 0;
            }
        }
    } else {
        CGFloat used = spacingTotal;
        for (NSUInteger index = 0; index < count; index++) {
            used += alongs[index];
        }
        CGFloat extra = availableAlong - used;
        if (extra > 0) {
            NSUInteger pick = 0;
            CGFloat best = 0;
            BOOL havePick = NO;
            for (NSUInteger index = 0; index < count; index++) {
                UIView *child = [visible objectAtIndex:index];
                CGFloat hugging = [child contentHuggingPriorityForAxis:vertical ? 1 : 0];
                if (!havePick || hugging < best) {
                    best = hugging;
                    pick = index;
                    havePick = YES;
                }
            }
            alongs[pick] += extra;
        } else if (extra < 0) {
            CGFloat remaining = -extra;
            while (remaining > 0.001) {
                NSUInteger pick = 0;
                CGFloat best = 0;
                BOOL havePick = NO;
                for (NSUInteger index = 0; index < count; index++) {
                    if (alongs[index] <= 0) {
                        continue;
                    }
                    UIView *child = [visible objectAtIndex:index];
                    CGFloat resistance = [child contentCompressionResistancePriorityForAxis:vertical ? 1 : 0];
                    if (!havePick || resistance < best) {
                        best = resistance;
                        pick = index;
                        havePick = YES;
                    }
                }
                if (!havePick) {
                    break;
                }
                CGFloat cut = remaining < alongs[pick] ? remaining : alongs[pick];
                alongs[pick] -= cut;
                remaining -= cut;
            }
        }
    }
    CGFloat baselineMax = 0;
    if ((_alignment == UIStackViewAlignmentFirstBaseline ||
         _alignment == UIStackViewAlignmentLastBaseline) && !vertical) {
        for (NSUInteger index = 0; index < count; index++) {
            CGFloat offset = [self gu_baselineOffset:[visible objectAtIndex:index]
                                              across:acrosses[index]
                                                last:_alignment == UIStackViewAlignmentLastBaseline];
            if (offset > baselineMax) {
                baselineMax = offset;
            }
        }
    }
    CGFloat cursor = vertical ? margins.top : margins.left;
    for (NSUInteger index = 0; index < count; index++) {
        UIView *child = [visible objectAtIndex:index];
        CGFloat along = alongs[index];
        CGFloat across = acrosses[index];
        CGRect current = [child frame];
        if (_alignment == UIStackViewAlignmentFill && hasMetrics[index]) {
            across = availableAcross;
        }
        if (along <= 0) {
            along = vertical ? current.size.height : current.size.width;
        }
        if (across <= 0) {
            across = vertical ? current.size.width : current.size.height;
        }
        CGFloat acrossPos;
        if (_alignment == UIStackViewAlignmentCenter) {
            CGFloat start = vertical ? margins.left : margins.top;
            acrossPos = start + (availableAcross - across) / 2;
        } else if (_alignment == UIStackViewAlignmentTrailing) {
            CGFloat end = vertical ? margins.left + availableAcross : margins.top + availableAcross;
            acrossPos = end - across;
        } else if ((_alignment == UIStackViewAlignmentFirstBaseline ||
                    _alignment == UIStackViewAlignmentLastBaseline) && !vertical) {
            acrossPos = margins.top + baselineMax -
                [self gu_baselineOffset:child across:across
                                   last:_alignment == UIStackViewAlignmentLastBaseline];
        } else {
            acrossPos = vertical ? margins.left : margins.top;
        }
        CGFloat alongPos;
        if (_distribution == UIStackViewDistributionEqualCentering) {
            CGFloat center = availableAlong * ((CGFloat)index + 0.5) / (CGFloat)count;
            CGFloat start = vertical ? margins.top : margins.left;
            alongPos = start + center - along / 2;
            if (alongPos < start) {
                alongPos = start;
            }
        } else {
            alongPos = cursor;
        }
        CGRect childFrame = vertical
            ? CGRectMake(acrossPos, alongPos, across, along)
            : CGRectMake(alongPos, acrossPos, along, across);
        [child setFrame:childFrame];
        if (_distribution == UIStackViewDistributionEqualSpacing) {
            cursor += along + gap;
        } else if (_distribution != UIStackViewDistributionEqualCentering) {
            cursor += along + [self customSpacingAfterView:child];
        }
    }
}

- (CGSize)intrinsicContentSize {
    BOOL vertical = _axis == UILayoutConstraintAxisVertical;
    CGFloat alongTotal = 0;
    CGFloat acrossMax = 0;
    NSUInteger visibleCount = 0;
    UIView *previous = nil;
    for (NSUInteger childIndex = 0; childIndex < [_arrangedSubviews count]; childIndex++) {
        UIView *child = [_arrangedSubviews objectAtIndex:childIndex];
        if ([child isHidden]) {
            continue;
        }
        CGFloat along, across;
        BOOL hasMetric;
        [self gu_childMetric:child vertical:vertical along:&along
                      across:&across hasMetric:&hasMetric];
        if (previous) {
            alongTotal += [self customSpacingAfterView:previous];
        }
        alongTotal += along;
        if (across > acrossMax) {
            acrossMax = across;
        }
        previous = child;
        visibleCount += 1;
    }
    if (visibleCount == 0) {
        return CGSizeMake(-1, -1);
    }
    if (_layoutMarginsRelativeArrangement) {
        UIEdgeInsets margins = [self layoutMargins];
        if (vertical) {
            alongTotal += margins.top + margins.bottom;
            acrossMax += margins.left + margins.right;
        } else {
            alongTotal += margins.left + margins.right;
            acrossMax += margins.top + margins.bottom;
        }
    }
    return vertical ? CGSizeMake(acrossMax, alongTotal) : CGSizeMake(alongTotal, acrossMax);
}

- (CGSize)sizeThatFits:(CGSize)size {
    return [self intrinsicContentSize];
}

@end

// --- UIPickerView ---------------------------------------------

@implementation UIPickerView

- (id)initWithFrame:(CGRect)frame {
    self = [super initWithFrame:frame];
    if (!self) {
        return nil;
    }
    _showsSelectionIndicator = NO;
    _componentCounts = [NSMutableArray array];
    _componentTitles = [NSMutableArray array];
    _componentWidths = [NSMutableArray array];
    _rowHeights = [NSMutableArray array];
    _selectedRows = [NSMutableArray array];
    return self;
}

- (id)dataSource {
    return _dataSource;
}

- (void)setDataSource:(id)dataSource {
    _dataSource = dataSource;
    IOSGuestPickerSetRefs(self, _dataSource, _delegate);
    [self reloadAllComponents];
}

- (id)delegate {
    return _delegate;
}

- (void)setDelegate:(id)delegate {
    _delegate = delegate;
    IOSGuestPickerSetRefs(self, _dataSource, _delegate);
    [self reloadAllComponents];
}

- (BOOL)showsSelectionIndicator {
    return _showsSelectionIndicator;
}

- (void)setShowsSelectionIndicator:(BOOL)shows {
    _showsSelectionIndicator = shows;
    IOSGuestPickerSetShows(self, shows ? 1 : 0);
}

- (NSInteger)gu_componentCount {
    if (_dataSource &&
        [_dataSource respondsToSelector:@selector(numberOfComponentsInPickerView:)]) {
        NSInteger count = [_dataSource numberOfComponentsInPickerView:self];
        if (count < 0) {
            count = 0;
        }
        if (count > 64) {
            count = 64;
        }
        return count;
    }
    return 1;
}

- (NSInteger)gu_rowCount:(NSInteger)component {
    if (_dataSource &&
        [_dataSource respondsToSelector:@selector(pickerView:numberOfRowsInComponent:)]) {
        NSInteger count = [_dataSource pickerView:self numberOfRowsInComponent:component];
        if (count < 0) {
            count = 0;
        }
        if (count > 100000) {
            count = 100000;
        }
        return count;
    }
    return 0;
}

- (NSString *)gu_titleForRow:(NSInteger)row component:(NSInteger)component {
    if (_delegate &&
        [_delegate respondsToSelector:@selector(pickerView:titleForRow:forComponent:)]) {
        return [_delegate pickerView:self titleForRow:row forComponent:component];
    }
    if (_delegate &&
        [_delegate respondsToSelector:@selector(pickerView:attributedTitleForRow:forComponent:)]) {
        id attributed = [_delegate pickerView:self attributedTitleForRow:row forComponent:component];
        if ([attributed respondsToSelector:@selector(string)]) {
            return [attributed string];
        }
        return nil;
    }
    if (_delegate &&
        [_delegate respondsToSelector:@selector(pickerView:viewForRow:forComponent:reusingView:)]) {
        UIView *view = [_delegate pickerView:self viewForRow:row forComponent:component reusingView:nil];
        if ([view isKindOfClass:[UILabel class]]) {
            return [(UILabel *)view text];
        }
        return nil;
    }
    return nil;
}

- (void)gu_reloadComponent:(NSInteger)component {
    NSInteger rows = [self gu_rowCount:component];
    NSMutableArray *titles = [NSMutableArray array];
    for (NSInteger row = 0; row < rows; row++) {
        NSString *title = [self gu_titleForRow:row component:component];
        [titles addObject:title ? title : @""];
    }
    while ((NSInteger)[_componentCounts count] <= component) {
        [_componentCounts addObject:[NSNumber numberWithLong:0]];
        [_componentTitles addObject:[NSMutableArray array]];
        [_componentWidths addObject:[NSNumber numberWithDouble:0]];
        [_rowHeights addObject:[NSNumber numberWithDouble:44]];
        [_selectedRows addObject:[NSNumber numberWithLong:-1]];
    }
    [_componentCounts replaceObjectAtIndex:(NSUInteger)component
                                withObject:[NSNumber numberWithLong:rows]];
    [_componentTitles replaceObjectAtIndex:(NSUInteger)component withObject:titles];
    CGFloat width = 0;
    if (_delegate &&
        [_delegate respondsToSelector:@selector(pickerView:widthForComponent:)]) {
        width = [_delegate pickerView:self widthForComponent:component];
    }
    [_componentWidths replaceObjectAtIndex:(NSUInteger)component
                                withObject:[NSNumber numberWithDouble:width]];
    CGFloat rowHeight = 44;
    if (_delegate &&
        [_delegate respondsToSelector:@selector(pickerView:rowHeightForComponent:)]) {
        rowHeight = [_delegate pickerView:self rowHeightForComponent:component];
        if (rowHeight <= 0) {
            rowHeight = 44;
        }
    }
    [_rowHeights replaceObjectAtIndex:(NSUInteger)component
                           withObject:[NSNumber numberWithDouble:rowHeight]];
    NSInteger selected = [[_selectedRows objectAtIndex:(NSUInteger)component] longValue];
    if (rows == 0) {
        selected = -1;
    } else if (selected < 0) {
        selected = 0;
    } else if (selected >= rows) {
        selected = rows - 1;
    }
    [_selectedRows replaceObjectAtIndex:(NSUInteger)component
                             withObject:[NSNumber numberWithLong:selected]];
    const char *titleBuffer[512];
    NSInteger buffered = rows > 512 ? 512 : rows;
    for (NSInteger row = 0; row < buffered; row++) {
        titleBuffer[row] = [[titles objectAtIndex:(NSUInteger)row] UTF8String];
    }
    IOSGuestPickerSetComponent(self, component, buffered, titleBuffer, width, rowHeight);
    IOSGuestPickerSetSelected(self, selected, component);
}

- (void)reloadAllComponents {
    NSInteger components = [self gu_componentCount];
    [_componentCounts removeAllObjects];
    [_componentTitles removeAllObjects];
    [_componentWidths removeAllObjects];
    [_rowHeights removeAllObjects];
    while ((NSInteger)[_selectedRows count] > components) {
        [_selectedRows removeLastObject];
    }
    for (NSInteger component = 0; component < components; component++) {
        [self gu_reloadComponent:component];
    }
    [self setNeedsDisplay];
}

- (void)reloadComponent:(NSInteger)component {
    if (component < 0 || component >= [self gu_componentCount]) {
        return;
    }
    [self gu_reloadComponent:component];
    [self setNeedsDisplay];
}

- (NSInteger)numberOfComponents {
    return (NSInteger)[_componentCounts count];
}

- (NSInteger)numberOfRowsInComponent:(NSInteger)component {
    if (component < 0 || component >= (NSInteger)[_componentCounts count]) {
        return 0;
    }
    return [[_componentCounts objectAtIndex:(NSUInteger)component] longValue];
}

- (CGSize)rowSizeForComponent:(NSInteger)component {
    CGFloat width = 0;
    CGFloat height = 44;
    if (component >= 0 && component < (NSInteger)[_componentWidths count]) {
        width = [[_componentWidths objectAtIndex:(NSUInteger)component] doubleValue];
        height = [[_rowHeights objectAtIndex:(NSUInteger)component] doubleValue];
    }
    if (width <= 0) {
        NSInteger components = [self numberOfComponents];
        width = components > 0 ? [self frame].size.width / components : [self frame].size.width;
    }
    return CGSizeMake(width, height);
}

- (UIView *)viewForRow:(NSInteger)row forComponent:(NSInteger)component {
    if (_delegate &&
        [_delegate respondsToSelector:@selector(pickerView:viewForRow:forComponent:reusingView:)]) {
        return [_delegate pickerView:self viewForRow:row forComponent:component reusingView:nil];
    }
    return nil;
}

- (void)selectRow:(NSInteger)row inComponent:(NSInteger)component animated:(BOOL)animated {
    NSInteger rows = [self numberOfRowsInComponent:component];
    if (rows == 0) {
        return;
    }
    NSInteger clamped = row;
    if (clamped < 0) {
        clamped = 0;
    }
    if (clamped >= rows) {
        clamped = rows - 1;
    }
    [_selectedRows replaceObjectAtIndex:(NSUInteger)component
                             withObject:[NSNumber numberWithLong:clamped]];
    IOSGuestPickerSetSelected(self, clamped, component);
    [self setNeedsDisplay];
}

- (NSInteger)selectedRowInComponent:(NSInteger)component {
    if (component < 0 || component >= (NSInteger)[_selectedRows count]) {
        return -1;
    }
    return [[_selectedRows objectAtIndex:(NSUInteger)component] longValue];
}

- (CGSize)intrinsicContentSize {
    return CGSizeMake(-1, 216);
}

- (CGSize)sizeThatFits:(CGSize)size {
    CGFloat width = size.width > 0 ? size.width : 320;
    return CGSizeMake(width, 216);
}

- (void)gu_syncPickerRow:(NSInteger)row component:(NSInteger)component {
    if (component < 0 || component >= (NSInteger)[_selectedRows count]) {
        return;
    }
    [_selectedRows replaceObjectAtIndex:(NSUInteger)component
                             withObject:[NSNumber numberWithLong:row]];
}

@end

@implementation NSValue (GuestGeometry)

+ (NSValue *)valueWithCGRect:(CGRect)rect {
    return [self valueWithBytes:&rect objCType:"{CGRect={CGPoint=dd}{CGSize=dd}}"];
}

+ (NSValue *)valueWithCGPoint:(CGPoint)point {
    return [self valueWithBytes:&point objCType:"{CGPoint=dd}"];
}

+ (NSValue *)valueWithCGSize:(CGSize)size {
    return [self valueWithBytes:&size objCType:"{CGSize=dd}"];
}

+ (NSValue *)valueWithUIEdgeInsets:(UIEdgeInsets)insets {
    return [self valueWithBytes:&insets objCType:"{UIEdgeInsets=dddd}"];
}

- (CGRect)CGRectValue {
    CGRect rect = CGRectMake(0, 0, 0, 0);
    [self getValue:&rect];
    return rect;
}

- (CGPoint)CGPointValue {
    CGPoint point = CGPointMake(0, 0);
    [self getValue:&point];
    return point;
}

- (CGSize)CGSizeValue {
    CGSize size = CGSizeMake(0, 0);
    [self getValue:&size];
    return size;
}

- (UIEdgeInsets)UIEdgeInsetsValue {
    UIEdgeInsets insets = UIEdgeInsetsMake(0, 0, 0, 0);
    [self getValue:&insets];
    return insets;
}

@end

// --- NSString drawing ------------------------------------------

@interface NSObject (GUParagraphStyle)
- (NSInteger)alignment;
- (NSInteger)lineBreakMode;
@end

NSString *const NSFontAttributeName = @"NSFont";
NSString *const NSForegroundColorAttributeName = @"NSForegroundColor";
NSString *const NSParagraphStyleAttributeName = @"NSParagraphStyle";

// Content compare through length/characterAtIndex: only:
// those dispatch host-side for host string keys and
// guest-side for guest keys, unlike UTF8String sends to
// host constant receivers.
static BOOL gu_string_content_equal(id a, id b) {
    if (a == b) {
        return YES;
    }
    if (!a || !b) {
        return NO;
    }
    NSUInteger length = [a length];
    if (length != [b length]) {
        return NO;
    }
    for (NSUInteger i = 0; i < length; i++) {
        if ([a characterAtIndex:i] != [b characterAtIndex:i]) {
            return NO;
        }
    }
    return YES;
}

static unsigned int gu_pack_rgba(double r, double g, double b, double a) {
    unsigned int ri = (unsigned int)(gu_clamp01(r) * 255.0 + 0.5);
    unsigned int gi = (unsigned int)(gu_clamp01(g) * 255.0 + 0.5);
    unsigned int bi = (unsigned int)(gu_clamp01(b) * 255.0 + 0.5);
    unsigned int ai = (unsigned int)(gu_clamp01(a) * 255.0 + 0.5);
    return (ri << 24) | (gi << 16) | (bi << 8) | ai;
}

static id gu_attribute_value(NSDictionary *attributes, NSString *name) {
    if (!attributes) {
        return nil;
    }
    id direct = [attributes objectForKey:name];
    if (direct) {
        return direct;
    }
    NSArray *keys = [attributes allKeys];
    for (NSUInteger i = 0; i < [keys count]; i++) {
        id key = [keys objectAtIndex:i];
        if (gu_string_content_equal(key, name)) {
            return [attributes objectForKey:key];
        }
    }
    return nil;
}

static void gu_draw_style(NSDictionary *attributes, double *size,
                          double *weight, NSInteger *italic,
                          NSInteger *mono, double *r, double *g, double *b,
                          double *a, NSInteger *alignment) {
    *size = 17;
    *weight = 0;
    *italic = 0;
    *mono = 0;
    *r = 0;
    *g = 0;
    *b = 0;
    *a = 1;
    *alignment = 0;
    UIFont *font = gu_attribute_value(attributes, NSFontAttributeName);
    if (font && [font isKindOfClass:[UIFont class]]) {
        *size = [font pointSize];
        *weight = font->_weight;
        *italic = font->_italic ? 1 : 0;
        *mono = font->_mono ? 1 : 0;
    }
    UIColor *color =
        gu_attribute_value(attributes, NSForegroundColorAttributeName);
    if (color && [color isKindOfClass:[UIColor class]]) {
        [color getRed:r green:g blue:b alpha:a];
    }
    id paragraph =
        gu_attribute_value(attributes, NSParagraphStyleAttributeName);
    if (paragraph && [paragraph respondsToSelector:@selector(alignment)]) {
        *alignment = [paragraph alignment];
    }
}

@implementation NSString (GuestDrawing)

- (void)drawAtPoint:(CGPoint)point withAttributes:(NSDictionary *)attrs {
    double size, weight, r, g, b, a;
    NSInteger italic, mono, alignment;
    gu_draw_style(attrs, &size, &weight, &italic, &mono, &r, &g, &b, &a,
                  &alignment);
    IOSGuestStringDraw([self UTF8String], point.x, point.y, 0, 0, 0, size,
                       weight, italic, mono, gu_pack_rgba(r, g, b, a),
                       alignment);
}

- (void)drawInRect:(CGRect)rect withAttributes:(NSDictionary *)attrs {
    double size, weight, r, g, b, a;
    NSInteger italic, mono, alignment;
    gu_draw_style(attrs, &size, &weight, &italic, &mono, &r, &g, &b, &a,
                  &alignment);
    IOSGuestStringDraw([self UTF8String], rect.origin.x, rect.origin.y,
                       rect.size.width, rect.size.height, 1, size, weight,
                       italic, mono, gu_pack_rgba(r, g, b, a), alignment);
}

- (CGSize)sizeWithAttributes:(NSDictionary *)attrs {
    double size, weight, r, g, b, a;
    NSInteger italic, mono, alignment;
    gu_draw_style(attrs, &size, &weight, &italic, &mono, &r, &g, &b, &a,
                  &alignment);
    return IOSGuestStringSize([self UTF8String], size, weight, italic, mono);
}

- (void)drawAtPoint:(CGPoint)point withFont:(UIFont *)font {
    double r = 0, g = 0, b = 0, a = 1;
    IOSGuestStringDraw([self UTF8String], point.x, point.y, 0, 0, 0,
                       font ? [font pointSize] : 17,
                       font ? font->_weight : 0,
                       font && font->_italic ? 1 : 0,
                       font && font->_mono ? 1 : 0, gu_pack_rgba(r, g, b, a),
                       0);
}

- (void)drawInRect:(CGRect)rect withFont:(UIFont *)font {
    IOSGuestStringDraw([self UTF8String], rect.origin.x, rect.origin.y,
                       rect.size.width, rect.size.height, 1,
                       font ? [font pointSize] : 17,
                       font ? font->_weight : 0,
                       font && font->_italic ? 1 : 0,
                       font && font->_mono ? 1 : 0, gu_pack_rgba(0, 0, 0, 1),
                       0);
}

- (CGSize)sizeWithFont:(UIFont *)font {
    return IOSGuestStringSize([self UTF8String],
                              font ? [font pointSize] : 17,
                              font ? font->_weight : 0,
                              font && font->_italic ? 1 : 0,
                              font && font->_mono ? 1 : 0);
}

- (CGRect)boundingRectWithSize:(CGSize)size
                       options:(NSInteger)options
                    attributes:(NSDictionary *)attrs
                       context:(id)context {
    CGSize measured = [self sizeWithAttributes:attrs];
    if (size.width > 0 && measured.width > size.width && (options & 1)) {
        double lines = measured.width / size.width;
        NSInteger whole = (NSInteger)lines;
        if (lines > whole) {
            whole++;
        }
        measured.width = size.width;
        measured.height *= whole;
    }
    return CGRectMake(0, 0, measured.width, measured.height);
}

@end

// --- UINib -----------------------------------------------------

@implementation UINib

+ (UINib *)nibWithNibName:(NSString *)name bundle:(NSBundle *)bundle {
    return [[UINib alloc] initWithNibName:name bundle:bundle];
}

+ (UINib *)nibWithData:(NSData *)data bundle:(NSBundle *)bundle {
    return [[UINib alloc] initWithData:data bundle:bundle];
}

- (id)initWithNibName:(NSString *)name bundle:(NSBundle *)bundle {
    self = [super init];
    if (!self) {
        return nil;
    }
    _nibName = name;
    _nibData = nil;
    return self;
}

- (id)initWithData:(NSData *)data bundle:(NSBundle *)bundle {
    self = [super init];
    if (!self) {
        return nil;
    }
    _nibName = nil;
    _nibData = data;
    return self;
}

- (NSArray *)instantiateWithOwner:(id)owner options:(NSDictionary *)options {
    long count;
    if (_nibData) {
        count = IOSGuestNibBridge(2, (long)[_nibData bytes],
                                  (long)[_nibData length], (long)owner);
    } else {
        count = IOSGuestNibBridge(
            1, (long)(_nibName ? [_nibName UTF8String] : ""),
            (long)owner, 0);
    }
    NSMutableArray *topLevels = [NSMutableArray array];
    for (long i = 0; i < count; i++) {
        id top = (id)IOSGuestNibBridge(3, i, 0, 0);
        if (top) {
            [topLevels addObject:top];
        }
    }
    return topLevels;
}

@end

// --- UIStoryboardSegue -----------------------------------------

@implementation UIStoryboardSegue

- (id)initWithIdentifier:(NSString *)identifier
                  source:(UIViewController *)source
             destination:(UIViewController *)destination {
    self = [super init];
    if (!self) {
        return nil;
    }
    _identifier = identifier;
    _sourceViewController = source;
    _destinationViewController = destination;
    return self;
}

- (NSString *)identifier {
    return _identifier;
}

- (UIViewController *)sourceViewController {
    return _sourceViewController;
}

- (UIViewController *)destinationViewController {
    return _destinationViewController;
}

- (void)perform {
    // The host performs the transition inside
    // performSegueWithIdentifier: (push or present) after
    // prepareForSegue; perform is the no-op tail of that.
}

@end

// --- UIStoryboard ----------------------------------------------

@implementation UIStoryboard

+ (UIStoryboard *)storyboardWithName:(NSString *)name bundle:(NSBundle *)bundle {
    return [[UIStoryboard alloc] initWithName:name bundle:bundle];
}

- (id)initWithName:(NSString *)name bundle:(NSBundle *)bundle {
    self = [super init];
    if (!self) {
        return nil;
    }
    _name = name;
    return self;
}

- (UIViewController *)instantiateInitialViewController {
    UIViewController *vc = (UIViewController *)IOSGuestNibBridge(
        4, (long)(_name ? [_name UTF8String] : ""), 0, 0);
    [vc setStoryboard:self];
    return vc;
}

- (UIViewController *)instantiateViewControllerWithIdentifier:(NSString *)identifier {
    UIViewController *vc = (UIViewController *)IOSGuestNibBridge(
        5, (long)(_name ? [_name UTF8String] : ""),
        (long)(identifier ? [identifier UTF8String] : ""), 0);
    [vc setStoryboard:self];
    return vc;
}

@end
