// Guest Metal fixture: a guest app exercising the
// guest Metal dylib end to end. It renders a red
// triangle on a blue clear color into a CAMetalLayer
// through MTLCreateSystemDefaultDevice, a command
// queue, an MSL library compiled from source, a render
// pipeline, and a vertex buffer, presenting each
// frame. The Move button rewrites the vertex buffer
// (triangle shifted right) and redraws. The PSB button
// encodes a physical-storage-buffer pointer slot into
// an argument buffer and commits it with a compute
// dispatch: on a tier 2 host the slot reads back as the
// target's device address plus 16; on a tier 1 host the
// commit refuses typed and the slot stays zero. A
// second, malformed encode (unaligned target offset)
// must refuse on every host. With no Metal device the
// app shows "No Metal device" and keeps running (the
// clean fallback).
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

static NSString *kIndexedSource =
    @"vertex float4 vertex_main(float3 position [[position]], "
    @"float4 color [[attribute(1)]]) {\n"
    @"    return float4(position, 1.0);\n"
    @"}\n"
    @"fragment float4 fragment_main(float4 in [[stage_in]]) {\n"
    @"    return in;\n"
    @"}\n";

static NSString *kTextureSource =
    @"vertex float4 vertex_main(float2 position [[position]], "
    @"float4 uv [[attribute(1)]]) {\n"
    @"    return float4(position, 0.0, 1.0);\n"
    @"}\n"
    @"fragment float4 fragment_main(float4 in [[stage_in]], "
    @"texture2d<float> tex [[texture(0)]], sampler s [[sampler(0)]]) {\n"
    @"    return tex.sample(s, in.xy);\n"
    @"}\n";

static NSString *kDepthSource =
    @"vertex float4 vertex_main(float3 position [[position]]) {\n"
    @"    return float4(position, 1.0);\n"
    @"}\n"
    @"fragment float4 fragment_main(float4 in [[stage_in]], "
    @"constant float4 *color [[buffer(0)]]) {\n"
    @"    return color[0];\n"
    @"}\n";

static NSString *kComputeSource =
    @"kernel void add_kernel(device const float *a [[buffer(0)]], "
    @"device const float *b [[buffer(1)]], "
    @"device float *out [[buffer(2)]], "
    @"uint gid [[thread_position_in_grid]]) {\n"
    @"    out[gid] = a[gid] + b[gid];\n"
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
    UILabel *_resultLabel;
    UILabel *_psbLabel;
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

- (MTLRenderPipelineState *)pipelineWithSource:(NSString *)source blend:(BOOL)blend {
    NSError *error = nil;
    MTLLibrary *library = [_device newLibraryWithSource:source options:nil error:&error];
    if (!library) {
        return nil;
    }
    MTLRenderPipelineDescriptor *desc = [[MTLRenderPipelineDescriptor alloc] init];
    desc.vertexFunction = [library newFunctionWithName:@"vertex_main"];
    desc.fragmentFunction = [library newFunctionWithName:@"fragment_main"];
    MTLRenderPipelineColorAttachmentDescriptor *att =
        [[desc colorAttachments] objectAtIndexedSubscript:0];
    att.pixelFormat = MTLPixelFormatBGRA8Unorm;
    if (blend) {
        att.blendingEnabled = YES;
        att.sourceRGBBlendFactor = MTLBlendFactorSourceAlpha;
        att.destinationRGBBlendFactor = MTLBlendFactorOneMinusSourceAlpha;
        att.sourceAlphaBlendFactor = MTLBlendFactorOne;
        att.destinationAlphaBlendFactor = MTLBlendFactorOneMinusSourceAlpha;
    }
    return [_device newRenderPipelineStateWithDescriptor:desc error:&error];
}

- (MTLRenderPassDescriptor *)passForDrawable:(CAMetalDrawable *)drawable
                                       clear:(MTLClearColor)clear {
    MTLRenderPassDescriptor *pass = [MTLRenderPassDescriptor renderPassDescriptor];
    MTLRenderPassColorAttachmentDescriptor *att =
        [[pass colorAttachments] objectAtIndexedSubscript:0];
    att.texture = [drawable texture];
    att.loadAction = MTLLoadActionClear;
    att.storeAction = MTLStoreActionStore;
    att.clearColor = clear;
    return pass;
}

- (void)finishBuffer:(MTLCommandBuffer *)commandBuffer drawable:(CAMetalDrawable *)drawable {
    [commandBuffer presentDrawable:drawable];
    [commandBuffer commit];
    [commandBuffer waitUntilCompleted];
    _statusLabel.text = [NSString stringWithFormat:@"Status: %lu",
                                                   (unsigned long)[commandBuffer status]];
}

- (void)indexedTapped:(id)sender {
    if (!_device) {
        return;
    }
    MTLRenderPipelineState *pipeline = [self pipelineWithSource:kIndexedSource blend:NO];
    if (!pipeline) {
        _statusLabel.text = @"Status: indexed-pipeline";
        return;
    }
    // Interleaved float3 position + float4 color.
    float verts[28] = {
        -0.8f, 0.8f, 0.5f, 1.0f, 0.0f, 0.0f, 1.0f,
        0.8f, 0.8f, 0.5f, 0.0f, 1.0f, 0.0f, 1.0f,
        -0.8f, -0.8f, 0.5f, 0.0f, 0.0f, 1.0f, 1.0f,
        0.8f, -0.8f, 0.5f, 1.0f, 1.0f, 1.0f, 1.0f,
    };
    unsigned short indices[6] = {0, 1, 2, 2, 1, 3};
    MTLBuffer *vbuf = [_device newBufferWithBytes:verts length:sizeof(verts) options:MTLStorageModeShared];
    MTLBuffer *ibuf = [_device newBufferWithBytes:indices length:sizeof(indices) options:MTLStorageModeShared];
    CAMetalDrawable *drawable = [_metalLayer nextDrawable];
    MTLCommandBuffer *cb = [_queue commandBuffer];
    MTLRenderCommandEncoder *enc = [cb renderCommandEncoderWithDescriptor:
        [self passForDrawable:drawable clear:MTLClearColorMake(0.0, 0.0, 0.0, 1.0)]];
    [enc setRenderPipelineState:pipeline];
    [enc setVertexBuffer:vbuf offset:0 atIndex:0];
    [enc drawIndexedPrimitives:MTLPrimitiveTypeTriangle indexCount:6
                     indexType:MTLIndexTypeUInt16 indexBuffer:ibuf indexBufferOffset:0];
    [enc endEncoding];
    [self finishBuffer:cb drawable:drawable];
}

- (void)textureTapped:(id)sender {
    if (!_device) {
        return;
    }
    MTLRenderPipelineState *pipeline = [self pipelineWithSource:kTextureSource blend:NO];
    if (!pipeline) {
        _statusLabel.text = @"Status: texture-pipeline";
        return;
    }
    MTLTextureDescriptor *tdesc = [MTLTextureDescriptor
        texture2DDescriptorWithPixelFormat:MTLPixelFormatRGBA8Unorm
                                     width:2 height:2 mipmapped:NO];
    tdesc.usage = MTLTextureUsageShaderRead;
    MTLTexture *texture = [_device newTextureWithDescriptor:tdesc];
    // Row 0: red, green. Row 1: blue, white.
    unsigned char pixels[16] = {
        255, 0, 0, 255, 0, 255, 0, 255,
        0, 0, 255, 255, 255, 255, 255, 255,
    };
    [texture replaceRegion:MTLRegionMake2D(0, 0, 2, 2) mipmapLevel:0
                 withBytes:pixels bytesPerRow:8];
    MTLSamplerState *sampler = [_device newSamplerStateWithDescriptor:[[MTLSamplerDescriptor alloc] init]];
    // Interleaved float2 position + float4 uv.
    float verts[24] = {
        -0.8f, 0.8f, 0.0f, 0.0f, 0.0f, 0.0f,
        0.8f, 0.8f, 1.0f, 0.0f, 0.0f, 0.0f,
        -0.8f, -0.8f, 0.0f, 1.0f, 0.0f, 0.0f,
        0.8f, -0.8f, 1.0f, 1.0f, 0.0f, 0.0f,
    };
    unsigned int indices[6] = {0, 1, 2, 2, 1, 3};
    MTLBuffer *vbuf = [_device newBufferWithBytes:verts length:sizeof(verts) options:MTLStorageModeShared];
    MTLBuffer *ibuf = [_device newBufferWithBytes:indices length:sizeof(indices) options:MTLStorageModeShared];
    CAMetalDrawable *drawable = [_metalLayer nextDrawable];
    MTLCommandBuffer *cb = [_queue commandBuffer];
    MTLRenderCommandEncoder *enc = [cb renderCommandEncoderWithDescriptor:
        [self passForDrawable:drawable clear:MTLClearColorMake(0.0, 0.0, 0.0, 1.0)]];
    [enc setRenderPipelineState:pipeline];
    [enc setVertexBuffer:vbuf offset:0 atIndex:0];
    [enc setFragmentTexture:texture atIndex:0];
    [enc setFragmentSamplerState:sampler atIndex:0];
    [enc drawIndexedPrimitives:MTLPrimitiveTypeTriangle indexCount:6
                     indexType:MTLIndexTypeUInt32 indexBuffer:ibuf indexBufferOffset:0];
    [enc endEncoding];
    [self finishBuffer:cb drawable:drawable];
}

- (void)computeTapped:(id)sender {
    if (!_device) {
        return;
    }
    NSError *error = nil;
    MTLLibrary *library = [_device newLibraryWithSource:kComputeSource options:nil error:&error];
    if (!library) {
        _statusLabel.text = @"Status: compute-library";
        return;
    }
    MTLComputePipelineState *pipeline = [_device
        newComputePipelineStateWithFunction:[library newFunctionWithName:@"add_kernel"]
                                      error:&error];
    if (!pipeline) {
        _statusLabel.text = @"Status: compute-pipeline";
        return;
    }
    float a[4] = {1.0f, 2.0f, 3.0f, 4.0f};
    float b[4] = {10.0f, 20.0f, 30.0f, 40.0f};
    MTLBuffer *abuf = [_device newBufferWithBytes:a length:sizeof(a) options:MTLStorageModeShared];
    MTLBuffer *bbuf = [_device newBufferWithBytes:b length:sizeof(b) options:MTLStorageModeShared];
    MTLBuffer *outbuf = [_device newBufferWithLength:16 options:MTLStorageModeShared];
    MTLCommandBuffer *cb = [_queue commandBuffer];
    MTLComputeCommandEncoder *enc = [cb computeCommandEncoder];
    [enc setComputePipelineState:pipeline];
    [enc setBuffer:abuf offset:0 atIndex:0];
    [enc setBuffer:bbuf offset:0 atIndex:1];
    [enc setBuffer:outbuf offset:0 atIndex:2];
    [enc dispatchThreadgroups:MTLSizeMake(1, 1, 1)
        threadsPerThreadgroup:MTLSizeMake(4, 1, 1)];
    [enc endEncoding];
    [cb commit];
    [cb waitUntilCompleted];
    float *out = (float *)[outbuf contents];
    _resultLabel.text = [NSString stringWithFormat:@"Compute: %d %d %d %d",
        (int)out[0], (int)out[1], (int)out[2], (int)out[3]];
    _statusLabel.text = [NSString stringWithFormat:@"Status: %lu",
                                                   (unsigned long)[cb status]];
    [self drawFrame];
}

- (void)psbTapped:(id)sender {
    if (!_device) {
        return;
    }
    NSError *error = nil;
    MTLLibrary *library = [_device newLibraryWithSource:kComputeSource options:nil error:&error];
    if (!library) {
        _psbLabel.text = @"PSB: library";
        return;
    }
    MTLComputePipelineState *pipeline = [_device
        newComputePipelineStateWithFunction:[library newFunctionWithName:@"add_kernel"]
                                      error:&error];
    if (!pipeline) {
        _psbLabel.text = @"PSB: pipeline";
        return;
    }
    NSUInteger tier = [_device argumentBuffersSupport];
    // Target: 16 guard bytes, then 60 u32 values.
    unsigned int targetData[64];
    for (int i = 0; i < 64; i++) {
        targetData[i] = 0xDEADBEEF;
    }
    for (int i = 0; i < 60; i++) {
        targetData[4 + i] = (unsigned int)(i * 7 + 3);
    }
    MTLBuffer *target = [_device newBufferWithBytes:targetData
                                             length:sizeof(targetData)
                                            options:MTLStorageModeShared];
    MTLBuffer *argbuf = [_device newBufferWithLength:16 options:MTLStorageModeShared];
    float b[4] = {10.0f, 20.0f, 30.0f, 40.0f};
    MTLBuffer *bbuf = [_device newBufferWithBytes:b length:sizeof(b) options:MTLStorageModeShared];
    MTLBuffer *outbuf = [_device newBufferWithLength:16 options:MTLStorageModeShared];

    MTLArgumentDescriptor *desc = [MTLArgumentDescriptor argumentDescriptor];
    desc.index = 0;
    desc.dataType = MTLDataTypePointer;
    desc.arrayLength = 1;
    MTLArgumentEncoder *encoder =
        [_device newArgumentEncoderWithArguments:[NSArray arrayWithObject:desc]];
    if (!encoder || [encoder encodedLength] != 16) {
        _psbLabel.text = @"PSB: encoder";
        return;
    }
    [encoder setArgumentBuffer:argbuf offset:0];
    [encoder setBuffer:target offset:16 atIndex:0];

    MTLCommandBuffer *cb = [_queue commandBuffer];
    MTLComputeCommandEncoder *enc = [cb computeCommandEncoder];
    [enc setComputePipelineState:pipeline];
    [enc setBuffer:argbuf offset:0 atIndex:0];
    [enc setBuffer:bbuf offset:0 atIndex:1];
    [enc setBuffer:outbuf offset:0 atIndex:2];
    [enc useResource:target usage:MTLResourceUsageRead];
    [enc dispatchThreadgroups:MTLSizeMake(1, 1, 1)
        threadsPerThreadgroup:MTLSizeMake(4, 1, 1)];
    [enc endEncoding];
    [cb commit];
    [cb waitUntilCompleted];
    unsigned long long slot = *(unsigned long long *)[argbuf contents];
    NSString *good;
    if ([cb status] == MTLCommandBufferStatusCompleted) {
        unsigned long long addr = [target gpuAddress];
        good = (slot != 0 && slot == addr + 16) ? @"ok" : @"badslot";
    } else {
        good = (slot == 0) ? @"refused" : @"partial";
    }

    // Malformed encode: an unaligned target offset must
    // refuse typed and leave the slot untouched.
    [encoder setBuffer:target offset:8 atIndex:0];
    MTLCommandBuffer *cb2 = [_queue commandBuffer];
    MTLComputeCommandEncoder *enc2 = [cb2 computeCommandEncoder];
    [enc2 setComputePipelineState:pipeline];
    [enc2 setBuffer:argbuf offset:0 atIndex:0];
    [enc2 setBuffer:bbuf offset:0 atIndex:1];
    [enc2 setBuffer:outbuf offset:0 atIndex:2];
    [enc2 useResource:target usage:MTLResourceUsageRead];
    [enc2 dispatchThreadgroups:MTLSizeMake(1, 1, 1)
        threadsPerThreadgroup:MTLSizeMake(4, 1, 1)];
    [enc2 endEncoding];
    [cb2 commit];
    [cb2 waitUntilCompleted];
    unsigned long long slot2 = *(unsigned long long *)[argbuf contents];
    NSString *bad = ([cb2 status] == MTLCommandBufferStatusError && slot2 == slot)
        ? @"refused" : @"accepted";
    _psbLabel.text = [NSString stringWithFormat:@"PSB tier: %lu good: %@ bad: %@",
                                                (unsigned long)tier, good, bad];
    _statusLabel.text = [NSString stringWithFormat:@"Status: %lu",
                                                   (unsigned long)[cb2 status]];
    [self drawFrame];
}

- (void)blendTapped:(id)sender {
    if (!_device) {
        return;
    }
    MTLRenderPipelineState *pipeline = [self pipelineWithSource:kShaderSource blend:YES];
    if (!pipeline) {
        _statusLabel.text = @"Status: blend-pipeline";
        return;
    }
    CAMetalDrawable *drawable = [_metalLayer nextDrawable];
    MTLCommandBuffer *cb = [_queue commandBuffer];
    MTLRenderCommandEncoder *enc = [cb renderCommandEncoderWithDescriptor:
        [self passForDrawable:drawable clear:MTLClearColorMake(0.0, 0.0, 1.0, 1.0)]];
    [enc setRenderPipelineState:pipeline];
    float verts[6] = {0.0f, 0.6f, -0.6f, -0.6f, 0.6f, -0.6f};
    MTLBuffer *vbuf = [_device newBufferWithBytes:verts length:sizeof(verts) options:MTLStorageModeShared];
    [enc setVertexBuffer:vbuf offset:0 atIndex:0];
    float halfRed[4] = {1.0f, 0.0f, 0.0f, 0.5f};
    [enc setFragmentBytes:halfRed length:sizeof(halfRed) atIndex:0];
    [enc drawPrimitives:MTLPrimitiveTypeTriangle vertexStart:0 vertexCount:3];
    [enc endEncoding];
    [self finishBuffer:cb drawable:drawable];
}

- (void)depthTapped:(id)sender {
    if (!_device) {
        return;
    }
    MTLRenderPipelineState *pipeline = [self pipelineWithSource:kDepthSource blend:NO];
    if (!pipeline) {
        _statusLabel.text = @"Status: depth-pipeline";
        return;
    }
    MTLTextureDescriptor *ddesc = [MTLTextureDescriptor
        texture2DDescriptorWithPixelFormat:MTLPixelFormatDepth32Float
                                     width:640 height:640 mipmapped:NO];
    ddesc.usage = MTLTextureUsageRenderTarget;
    MTLTexture *depthTexture = [_device newTextureWithDescriptor:ddesc];
    MTLDepthStencilDescriptor *dsdesc = [[MTLDepthStencilDescriptor alloc] init];
    dsdesc.depthCompareFunction = MTLCompareFunctionLess;
    dsdesc.depthWriteEnabled = YES;
    MTLDepthStencilState *depthState = [_device newDepthStencilStateWithDescriptor:dsdesc];
    float nearVerts[9] = {-0.3f, -0.3f, 0.25f, 0.3f, -0.3f, 0.25f, 0.0f, 0.3f, 0.25f};
    float farVerts[9] = {-0.9f, -0.9f, 0.75f, 0.9f, -0.9f, 0.75f, 0.0f, 0.9f, 0.75f};
    MTLBuffer *nearBuf = [_device newBufferWithBytes:nearVerts length:sizeof(nearVerts) options:MTLStorageModeShared];
    MTLBuffer *farBuf = [_device newBufferWithBytes:farVerts length:sizeof(farVerts) options:MTLStorageModeShared];
    CAMetalDrawable *drawable = [_metalLayer nextDrawable];
    MTLRenderPassDescriptor *pass = [self passForDrawable:drawable
                                                    clear:MTLClearColorMake(0.0, 0.0, 1.0, 1.0)];
    MTLRenderPassDepthAttachmentDescriptor *datt = [pass depthAttachment];
    datt.texture = depthTexture;
    datt.loadAction = MTLLoadActionClear;
    datt.storeAction = MTLStoreActionStore;
    datt.clearDepth = 1.0;
    MTLCommandBuffer *cb = [_queue commandBuffer];
    MTLRenderCommandEncoder *enc = [cb renderCommandEncoderWithDescriptor:pass];
    [enc setRenderPipelineState:pipeline];
    [enc setDepthStencilState:depthState];
    // Near red first, then far green: green must lose
    // the depth test where red already wrote 0.25.
    [enc setVertexBuffer:nearBuf offset:0 atIndex:0];
    float red[4] = {1.0f, 0.0f, 0.0f, 1.0f};
    [enc setFragmentBytes:red length:sizeof(red) atIndex:0];
    [enc drawPrimitives:MTLPrimitiveTypeTriangle vertexStart:0 vertexCount:3];
    [enc setVertexBuffer:farBuf offset:0 atIndex:0];
    float green[4] = {0.0f, 1.0f, 0.0f, 1.0f};
    [enc setFragmentBytes:green length:sizeof(green) atIndex:0];
    [enc drawPrimitives:MTLPrimitiveTypeTriangle vertexStart:0 vertexCount:3];
    [enc endEncoding];
    [self finishBuffer:cb drawable:drawable];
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

    struct { NSString *title; SEL action; CGFloat y; } stages[] = {
        {@"Indexed", @selector(indexedTapped:), 590},
        {@"Texture", @selector(textureTapped:), 630},
        {@"Compute", @selector(computeTapped:), 670},
        {@"Blend", @selector(blendTapped:), 710},
        {@"Depth", @selector(depthTapped:), 750},
        {@"PSB", @selector(psbTapped:), 790},
    };
    for (int i = 0; i < 6; i++) {
        UIButton *button = [UIButton buttonWithType:UIButtonTypeSystem];
        button.frame = CGRectMake(20, stages[i].y, 140, 36);
        [button setTitle:stages[i].title forState:UIControlStateNormal];
        [button addTarget:self action:stages[i].action forControlEvents:UIControlEventTouchUpInside];
        [self.view addSubview:button];
    }
    _resultLabel = [self labelAt:CGRectMake(20, 830, 340, 24) text:@"Result: -"];
    _psbLabel = [self labelAt:CGRectMake(170, 795, 220, 24) text:@"PSB: -"];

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
