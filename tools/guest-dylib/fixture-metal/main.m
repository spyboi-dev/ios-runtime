// Guest Metal fixture: a guest app exercising the
// guest Metal dylib end to end. It renders a red
// triangle on a blue clear color into a CAMetalLayer
// through MTLCreateSystemDefaultDevice, a command
// queue, an MSL library compiled from source, a render
// pipeline, and a vertex buffer, presenting each
// frame. The Move button rewrites the vertex buffer
// (triangle shifted right) and redraws. With no Metal
// device the app shows "No Metal device" and keeps
// running (the clean fallback).
#import "GuestMetal.h"
#import "GuestQuartzCore.h"

#ifndef NULL
#define NULL ((void *)0)
#endif

@class UIApplication;

NSString *NSStringFromClass(Class aClass);

static NSString *kShaderSource =
    @"vertex float4 vertex_main(float2 position [[position]]) {\n"
    @"    return float4(position, 0.0, 1.0);\n"
    @"}\n"
    @"fragment float4 fragment_main(float4 in [[stage_in]], "
    @"constant float4 *color [[buffer(0)]]) {\n"
    @"    return color[0];\n"
    @"}\n";

@interface MetalView : UIView
@end

@implementation MetalView

+ (Class)layerClass {
    return [CAMetalLayer class];
}

@end

@interface MetalViewController : UIViewController {
@public
    MTLDevice *_device;
    MTLCommandQueue *_queue;
    MTLRenderPipelineState *_pipeline;
    MTLBuffer *_vertexBuffer;
    CAMetalLayer *_metalLayer;
    UILabel *_statusLabel;
    BOOL _moved;
}
@end

@implementation MetalViewController

- (UILabel *)labelAt:(CGRect)frame text:(NSString *)text {
    UILabel *label = [[UILabel alloc] initWithFrame:frame];
    label.text = text;
    label.font = [UIFont systemFontOfSize:16];
    [self.view addSubview:label];
    return label;
}

- (void)drawFrame {
    CAMetalDrawable *drawable = [_metalLayer nextDrawable];
    if (!drawable) {
        _statusLabel.text = @"Status: nodrawable";
        return;
    }
    MTLRenderPassDescriptor *pass = [MTLRenderPassDescriptor renderPassDescriptor];
    MTLRenderPassColorAttachmentDescriptor *att =
        [[pass colorAttachments] objectAtIndexedSubscript:0];
    att.texture = [drawable texture];
    att.loadAction = MTLLoadActionClear;
    att.storeAction = MTLStoreActionStore;
    att.clearColor = MTLClearColorMake(0.0, 0.0, 1.0, 1.0);

    MTLCommandBuffer *commandBuffer = [_queue commandBuffer];
    MTLRenderCommandEncoder *encoder =
        [commandBuffer renderCommandEncoderWithDescriptor:pass];
    [encoder setRenderPipelineState:_pipeline];
    [encoder setVertexBuffer:_vertexBuffer offset:0 atIndex:0];
    float red[4] = {1.0f, 0.0f, 0.0f, 1.0f};
    [encoder setFragmentBytes:red length:sizeof(red) atIndex:0];
    [encoder drawPrimitives:MTLPrimitiveTypeTriangle vertexStart:0 vertexCount:3];
    [encoder endEncoding];
    [commandBuffer presentDrawable:drawable];
    [commandBuffer commit];
    [commandBuffer waitUntilCompleted];
    _statusLabel.text = [NSString stringWithFormat:@"Status: %lu",
                                                   (unsigned long)[commandBuffer status]];
}

- (void)moveTapped:(id)sender {
    if (!_device || _moved) {
        return;
    }
    _moved = YES;
    float *verts = (float *)[_vertexBuffer contents];
    // Shift the triangle right by 0.55 NDC.
    verts[0] = 0.55f;  verts[1] = 0.6f;
    verts[2] = -0.05f; verts[3] = -0.6f;
    verts[4] = 1.15f;  verts[5] = -0.6f;
    [_vertexBuffer didModifyRange:NSMakeRange(0, 24)];
    [self drawFrame];
}

- (void)viewDidLoad {
    [super viewDidLoad];
    self.view.backgroundColor = [UIColor whiteColor];
    [self labelAt:CGRectMake(20, 60, 300, 24) text:@"Guest Metal"];

    MetalView *metalView = [[MetalView alloc] initWithFrame:CGRectMake(35, 120, 320, 320)];
    [self.view addSubview:metalView];
    _metalLayer = (CAMetalLayer *)[metalView layer];

    _statusLabel = [self labelAt:CGRectMake(20, 460, 340, 24) text:@"Status: -"];

    UIButton *move = [UIButton buttonWithType:UIButtonTypeSystem];
    move.frame = CGRectMake(20, 500, 120, 40);
    [move setTitle:@"Move" forState:UIControlStateNormal];
    [move addTarget:self action:@selector(moveTapped:) forControlEvents:UIControlEventTouchUpInside];
    [self.view addSubview:move];

    _device = MTLCreateSystemDefaultDevice();
    if (!_device) {
        [self labelAt:CGRectMake(20, 560, 300, 24) text:@"No Metal device"];
        return;
    }
    [self labelAt:CGRectMake(20, 560, 340, 24) text:@"Metal OK"];
    _metalLayer.device = _device;
    _metalLayer.pixelFormat = MTLPixelFormatBGRA8Unorm;
    _metalLayer.drawableSize = CGSizeMake(640, 640);

    _queue = [_device newCommandQueue];
    NSError *error = nil;
    MTLLibrary *library = [_device newLibraryWithSource:kShaderSource options:nil error:&error];
    if (!library) {
        _statusLabel.text = @"Status: library";
        return;
    }
    MTLRenderPipelineDescriptor *desc = [[MTLRenderPipelineDescriptor alloc] init];
    desc.vertexFunction = [library newFunctionWithName:@"vertex_main"];
    desc.fragmentFunction = [library newFunctionWithName:@"fragment_main"];
    [[desc colorAttachments] objectAtIndexedSubscript:0].pixelFormat = MTLPixelFormatBGRA8Unorm;
    _pipeline = [_device newRenderPipelineStateWithDescriptor:desc error:&error];
    if (!_pipeline) {
        _statusLabel.text = @"Status: pipeline";
        return;
    }
    float verts[6] = {0.0f, 0.6f, -0.6f, -0.6f, 0.6f, -0.6f};
    _vertexBuffer = [_device newBufferWithBytes:verts
                                         length:sizeof(verts)
                                        options:MTLStorageModeShared];
    [self drawFrame];
}

@end

@interface MetalAppDelegate : NSObject {
@public
    UIWindow *_window;
}
@end

@implementation MetalAppDelegate

- (BOOL)application:(UIApplication *)application
    didFinishLaunchingWithOptions:(NSDictionary *)launchOptions {
    _window = [[UIWindow alloc] initWithFrame:[[UIScreen mainScreen] bounds]];
    MetalViewController *controller = [[MetalViewController alloc] init];
    _window.rootViewController = controller;
    [_window makeKeyAndVisible];
    return YES;
}

@end

int main(int argc, char *argv[]) {
    return UIApplicationMain(argc, argv, nil,
                             NSStringFromClass([MetalAppDelegate class]));
}
