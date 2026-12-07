// Guest layers fixture: a guest app exercising the guest
// QuartzCore dylib end to end (view layer corner-radius
// clipping and border, gradient/shape/text/opacity
// sublayers, a delegate-drawn layer, basic and keyframe
// animations, a display link). Links QuartzCore and
// UIKit by install name; the guest system image supplies
// both guest dylibs.
#import "GuestQuartzCore.h"

#ifndef NULL
#define NULL ((void *)0)
#endif

@class UIApplication;

NSString *NSStringFromClass(Class aClass);

void CGContextSetRGBFillColor(CGContextRef context, double r, double g,
                              double b, double a);
void CGContextFillRect(CGContextRef context, CGRect rect);

@interface LayersDrawer : NSObject
@end

@implementation LayersDrawer
- (void)drawLayer:(CALayer *)layer inContext:(CGContextRef)context {
    CGContextSetRGBFillColor(context, 1, 0.5, 0, 1);
    CGContextFillRect(context, [layer bounds]);
}
@end

@interface LayersViewController : UIViewController {
@public
    UIView *_card;
    CALayer *_opacityLayer;
    CAGradientLayer *_gradient;
    UILabel *_readLabel;
    UILabel *_tickLabel;
    LayersDrawer *_drawer;
    CADisplayLink *_link;
    NSInteger _ticks;
}
@end

@implementation LayersViewController

- (UILabel *)labelAt:(CGRect)frame text:(NSString *)text {
    UILabel *label = [[UILabel alloc] initWithFrame:frame];
    label.text = text;
    label.font = [UIFont systemFontOfSize:16];
    [self.view addSubview:label];
    return label;
}

- (void)updateReadback {
    _readLabel.text = [NSString
        stringWithFormat:@"R:%.0f O:%.1f S:%lu",
                         _card.layer.cornerRadius,
                         (double)_opacityLayer.opacity,
                         (unsigned long)[_card.layer.sublayers count]];
}

- (void)animateTapped:(id)sender {
    [CATransaction begin];
    [CATransaction setDisableActions:YES];
    [CATransaction setAnimationDuration:0.3];

    CABasicAnimation *corner =
        [CABasicAnimation animationWithKeyPath:@"cornerRadius"];
    corner.fromValue = [NSNumber numberWithDouble:24];
    corner.toValue = [NSNumber numberWithDouble:40];
    corner.duration = 0.3;
    corner.timingFunction =
        [CAMediaTimingFunction functionWithName:kCAMediaTimingFunctionEaseInEaseOut];
    [_card.layer addAnimation:corner forKey:@"corner"];

    CABasicAnimation *fade =
        [CABasicAnimation animationWithKeyPath:@"opacity"];
    fade.fromValue = [NSNumber numberWithFloat:0.5f];
    fade.toValue = [NSNumber numberWithFloat:1];
    fade.duration = 0.3;
    [_opacityLayer addAnimation:fade forKey:@"fade"];

    CAKeyframeAnimation *pulse =
        [CAKeyframeAnimation animationWithKeyPath:@"opacity"];
    pulse.values = [NSArray arrayWithObjects:
                                [NSNumber numberWithFloat:1],
                                [NSNumber numberWithFloat:0.5f],
                                [NSNumber numberWithFloat:1], nil];
    pulse.keyTimes = [NSArray arrayWithObjects:
                                  [NSNumber numberWithFloat:0],
                                  [NSNumber numberWithFloat:0.5f],
                                  [NSNumber numberWithFloat:1], nil];
    pulse.duration = 0.6;
    [_gradient addAnimation:pulse forKey:@"pulse"];

    [CATransaction commit];
    [self updateReadback];
}

- (void)tick:(CADisplayLink *)link {
    _ticks++;
    _tickLabel.text =
        [NSString stringWithFormat:@"Ticks: %ld", (long)_ticks];
}

- (void)viewDidLoad {
    [super viewDidLoad];
    self.title = @"Layers";
    self.view.backgroundColor = [UIColor whiteColor];

    UILabel *title = [self labelAt:CGRectMake(20, 55, 350, 30)
                              text:@"Guest Layers"];
    title.font = [UIFont boldSystemFontOfSize:22];

    // Card with a rounded, clipped, bordered layer.
    _card = [[UIView alloc] initWithFrame:CGRectMake(40, 120, 310, 200)];
    _card.backgroundColor = [UIColor colorWithRed:0.9 green:0.9 blue:0.9
                                            alpha:1];
    _card.layer.cornerRadius = 24;
    _card.layer.masksToBounds = YES;
    _card.layer.borderWidth = 4;
    _card.layer.borderColor = [[UIColor redColor] CGColor];
    [self.view addSubview:_card];

    // Green subview in the card's top-left corner: the
    // corner radius must clip it.
    UIView *corner = [[UIView alloc] initWithFrame:CGRectMake(0, 0, 60, 60)];
    corner.backgroundColor = [UIColor greenColor];
    [_card addSubview:corner];

    // Gradient sublayer: blue to yellow, horizontal.
    _gradient = [CAGradientLayer layer];
    _gradient.frame = CGRectMake(20, 20, 270, 60);
    _gradient.colors = [NSArray arrayWithObjects:
                                    (id)[[UIColor blueColor] CGColor],
                                    (id)[[UIColor yellowColor] CGColor], nil];
    _gradient.startPoint = CGPointMake(0, 0.5);
    _gradient.endPoint = CGPointMake(1, 0.5);
    [_card.layer addSublayer:_gradient];

    // Shape sublayer: a magenta triangle.
    CAShapeLayer *shape = [CAShapeLayer layer];
    shape.frame = CGRectMake(20, 100, 80, 60);
    CGMutablePathRef path = CGPathCreateMutable();
    CGPathMoveToPoint(path, NULL, 0, 60);
    CGPathAddLineToPoint(path, NULL, 40, 0);
    CGPathAddLineToPoint(path, NULL, 80, 60);
    CGPathCloseSubpath(path);
    shape.path = path;
    shape.fillColor = [[UIColor magentaColor] CGColor];
    [_card.layer addSublayer:shape];

    // Half-opacity black sublayer over the card gray.
    _opacityLayer = [CALayer layer];
    _opacityLayer.frame = CGRectMake(120, 100, 80, 60);
    _opacityLayer.backgroundColor = [[UIColor blackColor] CGColor];
    _opacityLayer.opacity = 0.5f;
    [_card.layer addSublayer:_opacityLayer];

    // Text sublayer.
    CATextLayer *text = [CATextLayer layer];
    text.frame = CGRectMake(210, 100, 90, 30);
    text.string = @"Layers";
    text.fontSize = 20;
    text.foregroundColor = [[UIColor redColor] CGColor];
    text.alignmentMode = kCAAlignmentCenter;
    [_card.layer addSublayer:text];

    // Delegate-drawn layer: orange fill.
    _drawer = [[LayersDrawer alloc] init];
    CALayer *drawn = [CALayer layer];
    drawn.frame = CGRectMake(40, 360, 120, 80);
    drawn.delegate = _drawer;
    [self.view.layer addSublayer:drawn];
    [drawn setNeedsDisplay];

    UIButton *animate = [UIButton buttonWithType:UIButtonTypeSystem];
    animate.frame = CGRectMake(40, 470, 120, 44);
    [animate setTitle:@"Animate" forState:UIControlStateNormal];
    [animate addTarget:self action:@selector(animateTapped:)
      forControlEvents:UIControlEventTouchUpInside];
    [self.view addSubview:animate];

    _readLabel = [self labelAt:CGRectMake(40, 530, 310, 30) text:@""];
    [self updateReadback];
    _tickLabel = [self labelAt:CGRectMake(40, 570, 310, 30) text:@"Ticks: 0"];

    _link = [CADisplayLink displayLinkWithTarget:self
                                        selector:@selector(tick:)];
    [_link addToRunLoop:nil forMode:@"common"];
}

@end

@interface LayersAppDelegate : NSObject {
@public
    UIWindow *_window;
}
@end

@implementation LayersAppDelegate
- (BOOL)application:(UIApplication *)application
    didFinishLaunchingWithOptions:(NSDictionary *)launchOptions {
    _window = [[UIWindow alloc]
        initWithFrame:[[UIScreen mainScreen] bounds]];
    LayersViewController *layers = [[LayersViewController alloc] init];
    _window.rootViewController = layers;
    [_window makeKeyAndVisible];
    return YES;
}
@end

int main(int argc, char *argv[]) {
    return UIApplicationMain(argc, argv, nil,
                             NSStringFromClass([LayersAppDelegate class]));
}
