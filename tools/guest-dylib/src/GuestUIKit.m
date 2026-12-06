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
    if ([view isKindOfClass:[UIControl class]]) {
        return 5;
    }
    return 0;
}

static id gu_first_responder = nil;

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
    [self setNeedsDisplay];
    if (_autoresizesSubviews &&
        (oldSize.width != frame.size.width || oldSize.height != frame.size.height)) {
        [self gu_autoresizeSubviewsFromSize:oldSize];
    }
    [self setNeedsLayout];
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

- (void)invalidateIntrinsicContentSize {
    [self setNeedsLayout];
}

- (void)setNeedsLayout {
}

- (void)layoutIfNeeded {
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
}

- (void)removeGestureRecognizer:(UIGestureRecognizer *)recognizer {
    [_gestureRecognizers removeObject:recognizer];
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
}

- (void)addConstraints:(NSArray *)constraints {
    for (NSUInteger i = 0; i < [constraints count]; i++) {
        [self addConstraint:[constraints objectAtIndex:i]];
    }
}

- (void)removeConstraint:(NSLayoutConstraint *)constraint {
    [_constraints removeObject:constraint];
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

- (id)layer {
    // CALayer arrives with the QuartzCore guest slice; nil
    // keeps layer messages safe no-ops until then.
    return nil;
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
    [self setNeedsDisplay];
}

- (BOOL)isHighlighted {
    return _highlighted;
}

- (void)setHighlighted:(BOOL)highlighted {
    _highlighted = highlighted;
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
    return NO;
}

- (BOOL)isTouchInside {
    return NO;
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
    return nil;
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
    _style = systemItem;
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
}

- (SEL)action {
    return _action;
}

- (void)setAction:(SEL)action {
    _action = action;
}

- (UIView *)customView {
    return _customView;
}

- (void)setCustomView:(UIView *)view {
    _customView = view;
}

@end

@implementation UINavigationItem

- (NSString *)title {
    return _title;
}

- (void)setTitle:(NSString *)title {
    _title = title;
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
}

- (UIBarButtonItem *)backBarButtonItem {
    return _backBarButtonItem;
}

- (void)setBackBarButtonItem:(UIBarButtonItem *)item {
    _backBarButtonItem = item;
}

- (UIBarButtonItem *)leftBarButtonItem {
    return _leftBarButtonItem;
}

- (void)setLeftBarButtonItem:(UIBarButtonItem *)item {
    _leftBarButtonItem = item;
    _leftBarButtonItems = item ? [NSArray arrayWithObject:item] : nil;
}

- (UIBarButtonItem *)rightBarButtonItem {
    return _rightBarButtonItem;
}

- (void)setRightBarButtonItem:(UIBarButtonItem *)item {
    _rightBarButtonItem = item;
    _rightBarButtonItems = item ? [NSArray arrayWithObject:item] : nil;
}

- (NSArray *)leftBarButtonItems {
    return _leftBarButtonItems;
}

- (void)setLeftBarButtonItems:(NSArray *)items {
    _leftBarButtonItems = items;
    _leftBarButtonItem = [items firstObject];
}

- (NSArray *)rightBarButtonItems {
    return _rightBarButtonItems;
}

- (void)setRightBarButtonItems:(NSArray *)items {
    _rightBarButtonItems = items;
    _rightBarButtonItem = [items firstObject];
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
}

- (NSString *)badgeValue {
    return _badgeValue;
}

- (void)setBadgeValue:(NSString *)value {
    _badgeValue = value;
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
    return self;
}

- (id)initWithNibName:(NSString *)nibName bundle:(NSBundle *)bundle {
    // Nib/storyboard loading arrives with a later slice; the
    // controller still loads a default view.
    return [self init];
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
    UIView *view = [[UIView alloc]
        initWithFrame:[[UIScreen mainScreen] bounds]];
    [view setBackgroundColor:[UIColor whiteColor]];
    [self setView:view];
}

- (void)viewDidLoad {
    _viewLoaded = YES;
}

- (void)gu_forwardAppearance:(BOOL)appearing did:(BOOL)did animated:(BOOL)animated {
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
    // UINavigationController arrives with the containers
    // slice; the parent walk lands there.
    return nil;
}

- (id)tabBarController {
    return nil;
}

- (id)splitViewController {
    return nil;
}

- (UINavigationItem *)navigationItem {
    if (!_navigationItem) {
        _navigationItem = [[UINavigationItem alloc] init];
        [_navigationItem setTitle:_title];
    }
    return _navigationItem;
}

- (UITabBarItem *)tabBarItem {
    if (!_tabBarItem) {
        _tabBarItem = [[UITabBarItem alloc] initWithTitle:_title
                                                     image:nil
                                                       tag:0];
    }
    return _tabBarItem;
}

- (void)setTabBarItem:(UITabBarItem *)item {
    _tabBarItem = item;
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
    return nil;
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
