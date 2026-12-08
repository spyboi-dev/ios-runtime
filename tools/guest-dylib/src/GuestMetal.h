// GuestMetal: the guest Metal dylib. MTLDevice and the
// command submission objects are implemented in guest
// code, shipping as a real arm64 Mach-O dylib in the
// guest system image at
// /System/Library/Frameworks/Metal.framework, so
// covered Metal selectors run as guest IMPs.
//
// The encoder serializes each command buffer into a
// fixed-header validated block (see guest_metal.rs);
// the host validates and executes it through
// metal-compat (MSL subset -> SPIR-V -> Vulkan/lavapipe
// on x86_64 hosts, CPU rasterizer elsewhere) and
// presents into the CAMetalLayer's host mirror.
// MTLCreateSystemDefaultDevice returns nil when the
// host GPU bridge is unavailable.
#ifndef GUEST_METAL_H
#define GUEST_METAL_H

#import "GuestFoundation.h"

// NSError is host Foundation (declaration only).
@interface NSError : NSObject
+ (NSError *)errorWithDomain:(NSString *)domain
                        code:(NSInteger)code
                    userInfo:(NSDictionary *)userInfo;
- (NSString *)localizedDescription;
@end

@class CAMetalDrawable;

// --- Types ----------------------------------------------------

typedef NSUInteger MTLPixelFormat;
typedef NSUInteger MTLLoadAction;
typedef NSUInteger MTLStoreAction;
typedef NSUInteger MTLPrimitiveType;
typedef NSUInteger MTLResourceOptions;
typedef NSUInteger MTLStorageMode;
typedef NSUInteger MTLTextureUsage;
typedef NSUInteger MTLTextureType;
typedef NSUInteger MTLCommandBufferStatus;
typedef NSUInteger MTLCompareFunction;

enum {
    MTLPixelFormatInvalid = 0,
    MTLPixelFormatBGRA8Unorm = 80,
    MTLPixelFormatRGBA8Unorm = 70,
    MTLPixelFormatDepth32Float = 252,
};

enum {
    MTLLoadActionDontCare = 0,
    MTLLoadActionLoad = 1,
    MTLLoadActionClear = 2,
};

enum {
    MTLStoreActionDontCare = 0,
    MTLStoreActionStore = 1,
};

enum {
    MTLPrimitiveTypePoint = 0,
    MTLPrimitiveTypeLine = 1,
    MTLPrimitiveTypeLineStrip = 2,
    MTLPrimitiveTypeTriangle = 3,
    MTLPrimitiveTypeTriangleStrip = 4,
};

enum {
    MTLStorageModeShared = 0,
    MTLStorageModeManaged = 1,
    MTLStorageModePrivate = 2,
};

enum {
    MTLTextureUsageUnknown = 0,
    MTLTextureUsageShaderRead = 1,
    MTLTextureUsageShaderWrite = 2,
    MTLTextureUsageRenderTarget = 4,
};

enum {
    MTLTextureType2D = 2,
};

enum {
    MTLCommandBufferStatusNotEnqueued = 0,
    MTLCommandBufferStatusEnqueued = 1,
    MTLCommandBufferStatusCommitted = 2,
    MTLCommandBufferStatusScheduled = 3,
    MTLCommandBufferStatusCompleted = 4,
    MTLCommandBufferStatusError = 5,
};

typedef struct {
    double red, green, blue, alpha;
} MTLClearColor;

static inline MTLClearColor MTLClearColorMake(double r, double g, double b, double a) {
    MTLClearColor c;
    c.red = r; c.green = g; c.blue = b; c.alpha = a;
    return c;
}

// --- Forward declarations --------------------------------------

@class MTLDevice, MTLCommandQueue, MTLCommandBuffer;
@class MTLRenderCommandEncoder, MTLRenderPipelineState;
@class MTLLibrary, MTLFunction, MTLBuffer, MTLTexture;
@class MTLRenderPassDescriptor, MTLRenderPipelineDescriptor;
@class MTLTextureDescriptor, MTLCompileOptions;
@class MTLDepthStencilDescriptor, MTLDepthStencilState;
@class MTLRenderPassColorAttachmentDescriptor;
@class MTLRenderPipelineColorAttachmentDescriptor;

typedef void (^MTLCommandBufferHandler)(MTLCommandBuffer *);

// --- MTLBuffer --------------------------------------------------

@interface MTLBuffer : NSObject {
@public
    unsigned long long _hostId;
    void *_storage;
    NSUInteger _length;
    MTLDevice *_device;
}
- (NSUInteger)length;
- (void *)contents;
- (void)didModifyRange:(NSRange)range;
- (MTLDevice *)device;
@end

// --- MTLTexture -------------------------------------------------

@interface MTLTexture : NSObject {
@public
    unsigned long long _hostId;
    NSUInteger _width;
    NSUInteger _height;
    MTLPixelFormat _pixelFormat;
    MTLDevice *_device;
}
- (NSUInteger)width;
- (NSUInteger)height;
- (MTLPixelFormat)pixelFormat;
- (MTLTextureType)textureType;
- (MTLDevice *)device;
@end

@interface MTLTextureDescriptor : NSObject {
@public
    NSUInteger _width;
    NSUInteger _height;
    MTLPixelFormat _pixelFormat;
    MTLTextureUsage _usage;
    MTLStorageMode _storageMode;
}
+ (MTLTextureDescriptor *)texture2DDescriptorWithPixelFormat:(MTLPixelFormat)format
                                                      width:(NSUInteger)width
                                                     height:(NSUInteger)height
                                                  mipmapped:(BOOL)mipmapped;
- (NSUInteger)width;
- (void)setWidth:(NSUInteger)width;
- (NSUInteger)height;
- (void)setHeight:(NSUInteger)height;
- (MTLPixelFormat)pixelFormat;
- (void)setPixelFormat:(MTLPixelFormat)format;
- (MTLTextureUsage)usage;
- (void)setUsage:(MTLTextureUsage)usage;
- (MTLStorageMode)storageMode;
- (void)setStorageMode:(MTLStorageMode)mode;
@end

// --- MTLLibrary / MTLFunction -----------------------------------

@interface MTLFunction : NSObject {
@public
    MTLLibrary *_library;
    NSString *_name;
    NSInteger _stage; // 0 vertex, 1 fragment
}
- (NSString *)name;
@end

@interface MTLLibrary : NSObject {
@public
    unsigned long long _hostId;
    MTLDevice *_device;
}
- (MTLFunction *)newFunctionWithName:(NSString *)name;
- (NSArray *)functionNames;
@end

@interface MTLCompileOptions : NSObject
@end

// --- Render pipeline --------------------------------------------

@interface MTLRenderPipelineColorAttachmentDescriptor : NSObject {
@public
    MTLPixelFormat _pixelFormat;
    BOOL _blendingEnabled;
}
- (MTLPixelFormat)pixelFormat;
- (void)setPixelFormat:(MTLPixelFormat)format;
- (BOOL)blendingEnabled;
- (void)setBlendingEnabled:(BOOL)enabled;
@end

@interface MTLRenderPipelineColorAttachmentDescriptorArray : NSObject {
@public
    MTLRenderPipelineColorAttachmentDescriptor *_slots[8];
}
- (MTLRenderPipelineColorAttachmentDescriptor *)objectAtIndexedSubscript:(NSUInteger)index;
- (void)setObject:(MTLRenderPipelineColorAttachmentDescriptor *)object
    atIndexedSubscript:(NSUInteger)index;
@end

@interface MTLRenderPipelineDescriptor : NSObject {
@public
    MTLFunction *_vertexFunction;
    MTLFunction *_fragmentFunction;
    MTLRenderPipelineColorAttachmentDescriptorArray *_colorAttachments;
    NSString *_label;
}
- (MTLFunction *)vertexFunction;
- (void)setVertexFunction:(MTLFunction *)function;
- (MTLFunction *)fragmentFunction;
- (void)setFragmentFunction:(MTLFunction *)function;
- (MTLRenderPipelineColorAttachmentDescriptorArray *)colorAttachments;
- (NSString *)label;
- (void)setLabel:(NSString *)label;
@end

@interface MTLRenderPipelineState : NSObject {
@public
    unsigned long long _hostId;
    MTLDevice *_device;
}
- (MTLDevice *)device;
@end

// --- Depth/stencil (storage-level) ------------------------------

@interface MTLDepthStencilDescriptor : NSObject {
@public
    MTLCompareFunction _depthCompareFunction;
    BOOL _depthWriteEnabled;
}
- (MTLCompareFunction)depthCompareFunction;
- (void)setDepthCompareFunction:(MTLCompareFunction)function;
- (BOOL)depthWriteEnabled;
- (void)setDepthWriteEnabled:(BOOL)enabled;
@end

@interface MTLDepthStencilState : NSObject
@end

// --- Render pass ------------------------------------------------

@interface MTLRenderPassColorAttachmentDescriptor : NSObject {
@public
    MTLTexture *_texture;
    MTLLoadAction _loadAction;
    MTLStoreAction _storeAction;
    MTLClearColor _clearColor;
}
- (MTLTexture *)texture;
- (void)setTexture:(MTLTexture *)texture;
- (MTLLoadAction)loadAction;
- (void)setLoadAction:(MTLLoadAction)action;
- (MTLStoreAction)storeAction;
- (void)setStoreAction:(MTLStoreAction)action;
- (MTLClearColor)clearColor;
- (void)setClearColor:(MTLClearColor)color;
@end

@interface MTLRenderPassColorAttachmentDescriptorArray : NSObject {
@public
    MTLRenderPassColorAttachmentDescriptor *_slots[8];
}
- (MTLRenderPassColorAttachmentDescriptor *)objectAtIndexedSubscript:(NSUInteger)index;
- (void)setObject:(MTLRenderPassColorAttachmentDescriptor *)object
    atIndexedSubscript:(NSUInteger)index;
@end

@interface MTLRenderPassDescriptor : NSObject {
@public
    MTLRenderPassColorAttachmentDescriptorArray *_colorAttachments;
}
+ (MTLRenderPassDescriptor *)renderPassDescriptor;
- (MTLRenderPassColorAttachmentDescriptorArray *)colorAttachments;
@end

// --- Command encoder / buffer / queue ---------------------------

@interface MTLRenderCommandEncoder : NSObject {
@public
    MTLCommandBuffer *_commandBuffer;
    unsigned char *_block;
    NSUInteger _blockLength;
    NSUInteger _blockCapacity;
    NSUInteger _entryCount;
    BOOL _ended;
}
- (void)setRenderPipelineState:(MTLRenderPipelineState *)state;
- (void)setVertexBuffer:(MTLBuffer *)buffer offset:(NSUInteger)offset atIndex:(NSUInteger)index;
- (void)setVertexBytes:(const void *)bytes length:(NSUInteger)length atIndex:(NSUInteger)index;
- (void)setFragmentBuffer:(MTLBuffer *)buffer offset:(NSUInteger)offset atIndex:(NSUInteger)index;
- (void)setFragmentBytes:(const void *)bytes length:(NSUInteger)length atIndex:(NSUInteger)index;
- (void)setDepthStencilState:(MTLDepthStencilState *)state;
- (void)drawPrimitives:(MTLPrimitiveType)primitiveType
           vertexStart:(NSUInteger)vertexStart
           vertexCount:(NSUInteger)vertexCount;
- (void)endEncoding;
@end

@interface MTLCommandBuffer : NSObject {
@public
    MTLCommandQueue *_queue;
    MTLRenderCommandEncoder *_encoder;
    unsigned long long _presentDrawableId;
    MTLCommandBufferStatus _status;
    MTLCommandBufferHandler _completedHandler;
    NSString *_label;
}
- (MTLRenderCommandEncoder *)renderCommandEncoderWithDescriptor:(MTLRenderPassDescriptor *)descriptor;
- (void)presentDrawable:(id)drawable;
- (void)addCompletedHandler:(MTLCommandBufferHandler)handler;
- (void)commit;
- (void)waitUntilCompleted;
- (MTLCommandBufferStatus)status;
- (NSString *)label;
- (void)setLabel:(NSString *)label;
@end

@interface MTLCommandQueue : NSObject {
@public
    unsigned long long _hostId;
    MTLDevice *_device;
}
- (MTLCommandBuffer *)commandBuffer;
- (MTLDevice *)device;
@end

// --- Device -----------------------------------------------------

@interface MTLDevice : NSObject {
@public
    unsigned long long _hostId;
    NSString *_name;
}
- (NSString *)name;
- (MTLCommandQueue *)newCommandQueue;
- (MTLLibrary *)newLibraryWithSource:(NSString *)source
                             options:(MTLCompileOptions *)options
                               error:(NSError **)error;
- (MTLRenderPipelineState *)newRenderPipelineStateWithDescriptor:(MTLRenderPipelineDescriptor *)descriptor
                                                           error:(NSError **)error;
- (MTLBuffer *)newBufferWithBytes:(const void *)bytes
                           length:(NSUInteger)length
                          options:(MTLResourceOptions)options;
- (MTLBuffer *)newBufferWithLength:(NSUInteger)length options:(MTLResourceOptions)options;
- (MTLTexture *)newTextureWithDescriptor:(MTLTextureDescriptor *)descriptor;
- (MTLDepthStencilState *)newDepthStencilStateWithDescriptor:(MTLDepthStencilDescriptor *)descriptor;
- (BOOL)supportsFamily:(NSInteger)family;
@end

MTLDevice *MTLCreateSystemDefaultDevice(void);

#endif
