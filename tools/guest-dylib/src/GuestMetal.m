// GuestMetal implementation: the guest Metal dylib.
// API state lives in guest objects; the render encoder
// serializes commands into a fixed-header validated
// block (magic "MTL1", version 1, entry count, total
// bytes; 8-byte-aligned entries of opcode + payload
// length + payload) and commit hands the block to the
// host bridge (index 1022, crates/android-bridge/src/
// guest_metal.rs), which validates every entry and
// referenced object before executing anything.
//
// MSL subset (host metal-compat parser): one vertex
// function taking `float2 position [[position]]` fed
// from vertex buffer/bytes index 0 (float2 per vertex)
// with an optional `constant float2 *scale
// [[buffer(1)]]` uniform, and one fragment function
// taking `float4 in [[stage_in]]` (interpolated white)
// with an optional `constant float4 *color
// [[buffer(0)]]` uniform fed from fragment
// buffer/bytes index 0. Triangle primitives only.
#import "GuestMetal.h"

// --- Host Metal bridge ------------------------------------------

long IOSGuestMetalBridge(long op, long a, long b, long c, long d, long e, long f);

unsigned long strlen(const char *s);

enum {
    GMOpDeviceCreate = 1,
    GMOpQueueCreate = 2,
    GMOpLibraryCreate = 3,
    GMOpFunctionLookup = 4,
    GMOpPipelineCreate = 5,
    GMOpBufferCreate = 6,
    GMOpTextureCreate = 7,
    GMOpNextDrawable = 8,
    GMOpCommit = 9,
    GMOpLastError = 10,
    GMOpDeviceInfo = 11,
    GMOpTextureInfo = 12,
};

// Block entry opcodes (must match guest_metal.rs).
enum {
    GMEntryBeginPass = 1,
    GMEntrySetPipeline = 2,
    GMEntrySetVertexBuffer = 3,
    GMEntrySetVertexBytes = 4,
    GMEntrySetFragmentBuffer = 5,
    GMEntrySetFragmentBytes = 6,
    GMEntryDraw = 7,
    GMEntryPresent = 8,
    GMEntryEndPass = 9,
};

// --- Arena --------------------------------------------------------

#define GM_ARENA_SIZE (4 * 1024 * 1024)
static unsigned char gm_arena[GM_ARENA_SIZE];
static NSUInteger gm_arena_next = 0;

static void *gm_alloc(NSUInteger size) {
    NSUInteger aligned = (gm_arena_next + 15) & ~(NSUInteger)15;
    if (aligned + size > GM_ARENA_SIZE) {
        return (void *)0;
    }
    gm_arena_next = aligned + size;
    return gm_arena + aligned;
}

static void gm_memcpy(void *dst, const void *src, NSUInteger n) {
    unsigned char *d = (unsigned char *)dst;
    const unsigned char *s = (const unsigned char *)src;
    for (NSUInteger i = 0; i < n; i++) {
        d[i] = s[i];
    }
}

static void gm_memset(void *dst, int v, NSUInteger n) {
    unsigned char *d = (unsigned char *)dst;
    for (NSUInteger i = 0; i < n; i++) {
        d[i] = (unsigned char)v;
    }
}

// --- Errors -------------------------------------------------------

static NSError *gm_error(NSString *message) {
    return [NSError errorWithDomain:@"MTLErrorDomain"
                               code:1
                           userInfo:[NSDictionary dictionaryWithObject:message
                                                                forKey:@"NSLocalizedDescription"]];
}

static NSError *gm_last_error(void) {
    char buf[512];
    long code = IOSGuestMetalBridge(GMOpLastError, (long)buf, 511, 0, 0, 0, 0);
    (void)code;
    // The host returns the message length in the second
    // result slot; the bridge prototype returns long, so
    // read the NUL-terminated copy instead: the host
    // wrote at most 511 bytes; terminate defensively.
    buf[511] = 0;
    return gm_error([NSString stringWithUTF8String:buf]);
}

// --- Block building -------------------------------------------------

static void gm_block_reserve(MTLRenderCommandEncoder *enc, NSUInteger extra) {
    if (enc->_blockLength + extra <= enc->_blockCapacity) {
        return;
    }
    NSUInteger cap = enc->_blockCapacity ? enc->_blockCapacity * 2 : 1024;
    while (cap < enc->_blockLength + extra) {
        cap *= 2;
    }
    unsigned char *next = (unsigned char *)gm_alloc(cap);
    if (!next) {
        return;
    }
    if (enc->_block) {
        gm_memcpy(next, enc->_block, enc->_blockLength);
    }
    enc->_block = next;
    enc->_blockCapacity = cap;
}

static void gm_block_entry(MTLRenderCommandEncoder *enc, unsigned int opcode,
                           const void *payload, NSUInteger payloadLen) {
    NSUInteger total = 8 + payloadLen;
    NSUInteger padded = (total + 7) & ~(NSUInteger)7;
    gm_block_reserve(enc, padded);
    if (!enc->_block) {
        return;
    }
    unsigned char *p = enc->_block + enc->_blockLength;
    unsigned int op = opcode;
    unsigned int len = (unsigned int)payloadLen;
    gm_memcpy(p, &op, 4);
    gm_memcpy(p + 4, &len, 4);
    if (payloadLen > 0) {
        gm_memcpy(p + 8, payload, payloadLen);
    }
    if (padded > total) {
        gm_memset(p + total, 0, padded - total);
    }
    enc->_blockLength += padded;
    enc->_entryCount += 1;
}

static void gm_block_u64(MTLRenderCommandEncoder *enc, unsigned int opcode,
                         unsigned long long v) {
    gm_block_entry(enc, opcode, &v, 8);
}

// --- MTLBuffer ------------------------------------------------------

@implementation MTLBuffer

- (NSUInteger)length { return _length; }
- (void *)contents { return _storage; }
- (void)didModifyRange:(NSRange)range { (void)range; }
- (MTLDevice *)device { return _device; }

@end

// --- MTLTexture -----------------------------------------------------

@implementation MTLTexture

// Internal: CAMetalDrawable (QuartzCore dylib) wraps a
// host render target in a guest texture object.
- (void)gm_setHostId:(unsigned long long)hostId
               width:(NSUInteger)width
              height:(NSUInteger)height {
    _hostId = hostId;
    _width = width;
    _height = height;
    _pixelFormat = MTLPixelFormatBGRA8Unorm;
}

- (NSUInteger)width { return _width; }
- (NSUInteger)height { return _height; }
- (MTLPixelFormat)pixelFormat { return _pixelFormat; }
- (MTLTextureType)textureType { return MTLTextureType2D; }
- (MTLDevice *)device { return _device; }

@end

@implementation MTLTextureDescriptor

+ (MTLTextureDescriptor *)texture2DDescriptorWithPixelFormat:(MTLPixelFormat)format
                                                      width:(NSUInteger)width
                                                     height:(NSUInteger)height
                                                  mipmapped:(BOOL)mipmapped {
    (void)mipmapped;
    MTLTextureDescriptor *desc = [[MTLTextureDescriptor alloc] init];
    desc->_width = width;
    desc->_height = height;
    desc->_pixelFormat = format;
    desc->_usage = MTLTextureUsageRenderTarget;
    desc->_storageMode = MTLStorageModePrivate;
    return desc;
}

- (NSUInteger)width { return _width; }
- (void)setWidth:(NSUInteger)width { _width = width; }
- (NSUInteger)height { return _height; }
- (void)setHeight:(NSUInteger)height { _height = height; }
- (MTLPixelFormat)pixelFormat { return _pixelFormat; }
- (void)setPixelFormat:(MTLPixelFormat)format { _pixelFormat = format; }
- (MTLTextureUsage)usage { return _usage; }
- (void)setUsage:(MTLTextureUsage)usage { _usage = usage; }
- (MTLStorageMode)storageMode { return _storageMode; }
- (void)setStorageMode:(MTLStorageMode)mode { _storageMode = mode; }

@end

// --- MTLLibrary / MTLFunction ---------------------------------------

@implementation MTLFunction

- (NSString *)name { return _name; }

@end

@implementation MTLLibrary

- (MTLFunction *)newFunctionWithName:(NSString *)name {
    if (!name) {
        return nil;
    }
    const char *utf8 = [name UTF8String];
    long found = IOSGuestMetalBridge(GMOpFunctionLookup, (long)_hostId,
                                     (long)utf8, (long)strlen(utf8), 0, 0, 0);
    if (!found) {
        return nil;
    }
    MTLFunction *function = [[MTLFunction alloc] init];
    function->_library = self;
    function->_name = name;
    return function;
}

- (NSArray *)functionNames {
    return [NSArray array];
}

@end

@implementation MTLCompileOptions
@end

// --- Render pipeline --------------------------------------------------

@implementation MTLRenderPipelineColorAttachmentDescriptor

- (MTLPixelFormat)pixelFormat { return _pixelFormat; }
- (void)setPixelFormat:(MTLPixelFormat)format { _pixelFormat = format; }
- (BOOL)blendingEnabled { return _blendingEnabled; }
- (void)setBlendingEnabled:(BOOL)enabled { _blendingEnabled = enabled; }

@end

@implementation MTLRenderPipelineColorAttachmentDescriptorArray

- (MTLRenderPipelineColorAttachmentDescriptor *)objectAtIndexedSubscript:(NSUInteger)index {
    if (index >= 8) {
        return nil;
    }
    if (!_slots[index]) {
        _slots[index] = [[MTLRenderPipelineColorAttachmentDescriptor alloc] init];
    }
    return _slots[index];
}

- (void)setObject:(MTLRenderPipelineColorAttachmentDescriptor *)object
    atIndexedSubscript:(NSUInteger)index {
    if (index < 8) {
        _slots[index] = object;
    }
}

@end

@implementation MTLRenderPipelineDescriptor

- (id)init {
    self = [super init];
    if (!self) {
        return nil;
    }
    _colorAttachments = [[MTLRenderPipelineColorAttachmentDescriptorArray alloc] init];
    return self;
}

- (MTLFunction *)vertexFunction { return _vertexFunction; }
- (void)setVertexFunction:(MTLFunction *)function { _vertexFunction = function; }
- (MTLFunction *)fragmentFunction { return _fragmentFunction; }
- (void)setFragmentFunction:(MTLFunction *)function { _fragmentFunction = function; }
- (MTLRenderPipelineColorAttachmentDescriptorArray *)colorAttachments { return _colorAttachments; }
- (NSString *)label { return _label; }
- (void)setLabel:(NSString *)label { _label = label; }

@end

@implementation MTLRenderPipelineState

- (MTLDevice *)device { return _device; }

@end

// --- Depth/stencil (storage-level) ------------------------------------

@implementation MTLDepthStencilDescriptor

- (MTLCompareFunction)depthCompareFunction { return _depthCompareFunction; }
- (void)setDepthCompareFunction:(MTLCompareFunction)function { _depthCompareFunction = function; }
- (BOOL)depthWriteEnabled { return _depthWriteEnabled; }
- (void)setDepthWriteEnabled:(BOOL)enabled { _depthWriteEnabled = enabled; }

@end

@implementation MTLDepthStencilState
@end

// --- Render pass ------------------------------------------------------

@implementation MTLRenderPassColorAttachmentDescriptor

- (MTLTexture *)texture { return _texture; }
- (void)setTexture:(MTLTexture *)texture { _texture = texture; }
- (MTLLoadAction)loadAction { return _loadAction; }
- (void)setLoadAction:(MTLLoadAction)action { _loadAction = action; }
- (MTLStoreAction)storeAction { return _storeAction; }
- (void)setStoreAction:(MTLStoreAction)action { _storeAction = action; }
- (MTLClearColor)clearColor { return _clearColor; }
- (void)setClearColor:(MTLClearColor)color { _clearColor = color; }

@end

@implementation MTLRenderPassColorAttachmentDescriptorArray

- (MTLRenderPassColorAttachmentDescriptor *)objectAtIndexedSubscript:(NSUInteger)index {
    if (index >= 8) {
        return nil;
    }
    if (!_slots[index]) {
        _slots[index] = [[MTLRenderPassColorAttachmentDescriptor alloc] init];
    }
    return _slots[index];
}

- (void)setObject:(MTLRenderPassColorAttachmentDescriptor *)object
    atIndexedSubscript:(NSUInteger)index {
    if (index < 8) {
        _slots[index] = object;
    }
}

@end

@implementation MTLRenderPassDescriptor

+ (MTLRenderPassDescriptor *)renderPassDescriptor {
    return [[MTLRenderPassDescriptor alloc] init];
}

- (id)init {
    self = [super init];
    if (!self) {
        return nil;
    }
    _colorAttachments = [[MTLRenderPassColorAttachmentDescriptorArray alloc] init];
    return self;
}

- (MTLRenderPassColorAttachmentDescriptorArray *)colorAttachments { return _colorAttachments; }

@end

// --- Command encoder ----------------------------------------------------

@implementation MTLRenderCommandEncoder

- (void)setRenderPipelineState:(MTLRenderPipelineState *)state {
    gm_block_u64(self, GMEntrySetPipeline, state ? state->_hostId : 0);
}

- (void)setVertexBuffer:(MTLBuffer *)buffer offset:(NSUInteger)offset atIndex:(NSUInteger)index {
    unsigned char payload[24];
    unsigned long long id = buffer ? buffer->_hostId : 0;
    unsigned long long off = (unsigned long long)offset;
    unsigned int idx = (unsigned int)index;
    gm_memcpy(payload, &id, 8);
    gm_memcpy(payload + 8, &off, 8);
    gm_memcpy(payload + 16, &idx, 4);
    gm_memset(payload + 20, 0, 4);
    gm_block_entry(self, GMEntrySetVertexBuffer, payload, 20);
}

- (void)setVertexBytes:(const void *)bytes length:(NSUInteger)length atIndex:(NSUInteger)index {
    gm_block_reserve(self, 8 + 8 + length + 8);
    unsigned char header[8];
    unsigned int idx = (unsigned int)index;
    unsigned int len = (unsigned int)length;
    gm_memcpy(header, &idx, 4);
    gm_memcpy(header + 4, &len, 4);
    // Two-part entry: header then bytes, one entry.
    NSUInteger total = 8 + 8 + length;
    NSUInteger padded = (total + 7) & ~(NSUInteger)7;
    gm_block_reserve(self, padded);
    if (!_block) {
        return;
    }
    unsigned char *p = _block + _blockLength;
    unsigned int op = GMEntrySetVertexBytes;
    unsigned int plen = (unsigned int)(8 + length);
    gm_memcpy(p, &op, 4);
    gm_memcpy(p + 4, &plen, 4);
    gm_memcpy(p + 8, header, 8);
    if (length > 0) {
        gm_memcpy(p + 16, bytes, length);
    }
    if (padded > total) {
        gm_memset(p + total, 0, padded - total);
    }
    _blockLength += padded;
    _entryCount += 1;
}

- (void)setFragmentBuffer:(MTLBuffer *)buffer offset:(NSUInteger)offset atIndex:(NSUInteger)index {
    unsigned char payload[24];
    unsigned long long id = buffer ? buffer->_hostId : 0;
    unsigned long long off = (unsigned long long)offset;
    unsigned int idx = (unsigned int)index;
    gm_memcpy(payload, &id, 8);
    gm_memcpy(payload + 8, &off, 8);
    gm_memcpy(payload + 16, &idx, 4);
    gm_memset(payload + 20, 0, 4);
    gm_block_entry(self, GMEntrySetFragmentBuffer, payload, 20);
}

- (void)setFragmentBytes:(const void *)bytes length:(NSUInteger)length atIndex:(NSUInteger)index {
    NSUInteger total = 8 + 8 + length;
    NSUInteger padded = (total + 7) & ~(NSUInteger)7;
    gm_block_reserve(self, padded);
    if (!_block) {
        return;
    }
    unsigned char *p = _block + _blockLength;
    unsigned int op = GMEntrySetFragmentBytes;
    unsigned int plen = (unsigned int)(8 + length);
    unsigned int idx = (unsigned int)index;
    unsigned int len = (unsigned int)length;
    gm_memcpy(p, &op, 4);
    gm_memcpy(p + 4, &plen, 4);
    gm_memcpy(p + 8, &idx, 4);
    gm_memcpy(p + 12, &len, 4);
    if (length > 0) {
        gm_memcpy(p + 16, bytes, length);
    }
    if (padded > total) {
        gm_memset(p + total, 0, padded - total);
    }
    _blockLength += padded;
    _entryCount += 1;
}

- (void)setDepthStencilState:(MTLDepthStencilState *)state {
    (void)state;
}

- (void)drawPrimitives:(MTLPrimitiveType)primitiveType
           vertexStart:(NSUInteger)vertexStart
           vertexCount:(NSUInteger)vertexCount {
    unsigned char payload[12];
    unsigned int prim = (unsigned int)primitiveType;
    unsigned int start = (unsigned int)vertexStart;
    unsigned int count = (unsigned int)vertexCount;
    gm_memcpy(payload, &prim, 4);
    gm_memcpy(payload + 4, &start, 4);
    gm_memcpy(payload + 8, &count, 4);
    gm_block_entry(self, GMEntryDraw, payload, 12);
}

- (void)endEncoding {
    if (_ended) {
        return;
    }
    _ended = YES;
    gm_block_entry(self, GMEntryEndPass, (void *)0, 0);
}

@end

// --- Command buffer -----------------------------------------------------

@protocol GMDrawable
- (unsigned long long)gm_hostId;
@end

@implementation MTLCommandBuffer

- (MTLRenderCommandEncoder *)renderCommandEncoderWithDescriptor:(MTLRenderPassDescriptor *)descriptor {
    MTLRenderCommandEncoder *encoder = [[MTLRenderCommandEncoder alloc] init];
    encoder->_commandBuffer = self;
    _encoder = encoder;
    // Reserve the 16-byte block header; entries follow.
    gm_block_reserve(encoder, 16);
    encoder->_blockLength = 16;
    // Begin pass from color attachment 0.
    MTLRenderPassColorAttachmentDescriptor *att =
        [[descriptor colorAttachments] objectAtIndexedSubscript:0];
    unsigned char payload[28];
    unsigned long long tex = att->_texture ? att->_texture->_hostId : 0;
    unsigned int load = (unsigned int)att->_loadAction;
    float clear[4];
    clear[0] = (float)att->_clearColor.red;
    clear[1] = (float)att->_clearColor.green;
    clear[2] = (float)att->_clearColor.blue;
    clear[3] = (float)att->_clearColor.alpha;
    gm_memcpy(payload, &tex, 8);
    gm_memcpy(payload + 8, &load, 4);
    gm_memcpy(payload + 12, clear, 16);
    gm_block_entry(encoder, GMEntryBeginPass, payload, 28);
    return encoder;
}

- (void)presentDrawable:(id)drawable {
    if (drawable && [drawable respondsToSelector:@selector(gm_hostId)]) {
        _presentDrawableId = [(id<GMDrawable>)drawable gm_hostId];
    }
}

- (void)addCompletedHandler:(MTLCommandBufferHandler)handler {
    _completedHandler = handler;
}

- (void)commit {
    MTLRenderCommandEncoder *encoder = _encoder;
    if (!encoder) {
        _status = MTLCommandBufferStatusError;
        return;
    }
    [encoder endEncoding];
    if (_presentDrawableId != 0) {
        gm_block_u64(encoder, GMEntryPresent, _presentDrawableId);
    }
    // Finalize the header.
    unsigned int magic = 0x314C544D;
    unsigned int version = 1;
    unsigned int count = (unsigned int)encoder->_entryCount;
    unsigned int total = (unsigned int)encoder->_blockLength;
    gm_memcpy(encoder->_block, &magic, 4);
    gm_memcpy(encoder->_block + 4, &version, 4);
    gm_memcpy(encoder->_block + 8, &count, 4);
    gm_memcpy(encoder->_block + 12, &total, 4);
    long code = IOSGuestMetalBridge(GMOpCommit, (long)_queue->_hostId,
                                    (long)encoder->_block, (long)total, 0, 0, 0);
    _status = code == 0 ? MTLCommandBufferStatusCompleted : MTLCommandBufferStatusError;
    if (_completedHandler) {
        _completedHandler(self);
    }
}

- (void)waitUntilCompleted {
    // Commit executes synchronously host-side.
}

- (MTLCommandBufferStatus)status { return _status; }
- (NSString *)label { return _label; }
- (void)setLabel:(NSString *)label { _label = label; }

@end

// --- Command queue ------------------------------------------------------

@implementation MTLCommandQueue

- (MTLCommandBuffer *)commandBuffer {
    MTLCommandBuffer *buffer = [[MTLCommandBuffer alloc] init];
    buffer->_queue = self;
    buffer->_status = MTLCommandBufferStatusNotEnqueued;
    return buffer;
}

- (MTLDevice *)device { return _device; }

@end

// --- Device ---------------------------------------------------------------

@implementation MTLDevice

- (NSString *)name { return _name; }

- (MTLCommandQueue *)newCommandQueue {
    long hostId = IOSGuestMetalBridge(GMOpQueueCreate, (long)_hostId, 0, 0, 0, 0, 0);
    if (hostId == 0) {
        return nil;
    }
    MTLCommandQueue *queue = [[MTLCommandQueue alloc] init];
    queue->_hostId = (unsigned long long)hostId;
    queue->_device = self;
    return queue;
}

- (MTLLibrary *)newLibraryWithSource:(NSString *)source
                             options:(MTLCompileOptions *)options
                               error:(NSError **)error {
    (void)options;
    if (!source) {
        if (error) {
            *error = gm_error(@"nil Metal source");
        }
        return nil;
    }
    const char *utf8 = [source UTF8String];
    long hostId = IOSGuestMetalBridge(GMOpLibraryCreate, (long)_hostId,
                                  (long)utf8, (long)strlen(utf8), 0, 0, 0);
    if (hostId == 0) {
        if (error) {
            *error = gm_last_error();
        }
        return nil;
    }
    MTLLibrary *library = [[MTLLibrary alloc] init];
    library->_hostId = (unsigned long long)hostId;
    library->_device = self;
    return library;
}

- (MTLRenderPipelineState *)newRenderPipelineStateWithDescriptor:(MTLRenderPipelineDescriptor *)descriptor
                                                           error:(NSError **)error {
    MTLFunction *vertex = [descriptor vertexFunction];
    MTLFunction *fragment = [descriptor fragmentFunction];
    if (!vertex || !fragment || vertex->_library != fragment->_library) {
        if (error) {
            *error = gm_error(@"pipeline needs vertex and fragment functions from one library");
        }
        return nil;
    }
    const char *vname = [[vertex name] UTF8String];
    const char *fname = [[fragment name] UTF8String];
    long hostId = IOSGuestMetalBridge(GMOpPipelineCreate, (long)_hostId,
                                  (long)vertex->_library->_hostId,
                                  (long)vname, (long)strlen(vname),
                                  (long)fname, (long)strlen(fname));
    if (hostId == 0) {
        if (error) {
            *error = gm_last_error();
        }
        return nil;
    }
    MTLRenderPipelineState *state = [[MTLRenderPipelineState alloc] init];
    state->_hostId = (unsigned long long)hostId;
    state->_device = self;
    return state;
}

- (MTLBuffer *)newBufferWithBytes:(const void *)bytes
                           length:(NSUInteger)length
                          options:(MTLResourceOptions)options {
    (void)options;
    void *storage = gm_alloc(length > 0 ? length : 16);
    if (!storage) {
        return nil;
    }
    if (bytes && length > 0) {
        gm_memcpy(storage, bytes, length);
    }
    long hostId = IOSGuestMetalBridge(GMOpBufferCreate, (long)_hostId,
                                  (long)storage, (long)length, 0, 0, 0);
    if (hostId == 0) {
        return nil;
    }
    MTLBuffer *buffer = [[MTLBuffer alloc] init];
    buffer->_hostId = (unsigned long long)hostId;
    buffer->_storage = storage;
    buffer->_length = length;
    buffer->_device = self;
    return buffer;
}

- (MTLBuffer *)newBufferWithLength:(NSUInteger)length options:(MTLResourceOptions)options {
    return [self newBufferWithBytes:(void *)0 length:length options:options];
}

- (MTLTexture *)newTextureWithDescriptor:(MTLTextureDescriptor *)descriptor {
    long hostId = IOSGuestMetalBridge(GMOpTextureCreate, (long)_hostId,
                                  (long)[descriptor width], (long)[descriptor height],
                                  0, 0, 0);
    if (hostId == 0) {
        return nil;
    }
    MTLTexture *texture = [[MTLTexture alloc] init];
    texture->_hostId = (unsigned long long)hostId;
    texture->_width = [descriptor width];
    texture->_height = [descriptor height];
    texture->_pixelFormat = [descriptor pixelFormat];
    texture->_device = self;
    return texture;
}

- (MTLDepthStencilState *)newDepthStencilStateWithDescriptor:(MTLDepthStencilDescriptor *)descriptor {
    (void)descriptor;
    return [[MTLDepthStencilState alloc] init];
}

- (BOOL)supportsFamily:(NSInteger)family {
    (void)family;
    return NO;
}

@end

MTLDevice *MTLCreateSystemDefaultDevice(void) {
    long hostId = IOSGuestMetalBridge(GMOpDeviceCreate, 0, 0, 0, 0, 0, 0);
    if (hostId == 0) {
        return nil;
    }
    MTLDevice *device = [[MTLDevice alloc] init];
    device->_hostId = (unsigned long long)hostId;
    long backend = IOSGuestMetalBridge(GMOpDeviceInfo, hostId, 0, 0, 0, 0, 0);
    device->_name = backend == 1 ? @"iOS Runtime Metal (Vulkan)"
                                 : @"iOS Runtime Metal (CPU)";
    return device;
}
