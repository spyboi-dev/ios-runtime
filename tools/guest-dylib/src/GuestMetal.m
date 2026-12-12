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
//
// Argument buffers: MTLArgumentEncoder encodes pointer
// slots as physical-storage-buffer device addresses.
// The encode rides the command block (flushed when the
// argument buffer is bound); the host validates it
// against the PSB capability gate and writes the real
// device address into the slot, or fails the command
// buffer typed with nothing written. Residency is
// declared with useResource:usage:.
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
    GMOpTextureUpload = 14,
    GMOpPipelineBlend = 15,
    GMOpComputePipelineCreate = 16,
    GMOpBufferDeviceAddress = 17,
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
    GMEntryDrawIndexed = 10,
    GMEntrySetFragmentTexture = 11,
    GMEntryBeginCompute = 12,
    GMEntrySetComputePipeline = 13,
    GMEntrySetComputeBuffer = 14,
    GMEntryDispatch = 15,
    GMEntryEndCompute = 16,
    GMEntrySetDepthState = 17,
    GMEntrySetFragmentSampler = 18,
    GMEntryEncodePsbSlot = 19,
    GMEntryUseResource = 20,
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

static void gm_block_reserve(MTLCommandBuffer *enc, NSUInteger extra) {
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

static void gm_block_entry(MTLCommandBuffer *enc, unsigned int opcode,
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

static void gm_block_u64(MTLCommandBuffer *enc, unsigned int opcode,
                         unsigned long long v) {
    gm_block_entry(enc, opcode, &v, 8);
}

// --- MTLBuffer ------------------------------------------------------

@implementation MTLBuffer

- (NSUInteger)length { return _length; }
- (void *)contents { return _storage; }
- (void)didModifyRange:(NSRange)range { (void)range; }
- (MTLDevice *)device { return _device; }

- (unsigned long long)gpuAddress {
    long address = IOSGuestMetalBridge(GMOpBufferDeviceAddress, (long)_hostId,
                                       0, 0, 0, 0, 0);
    return (unsigned long long)address;
}

@end

// --- Argument buffers -----------------------------------------------

@implementation MTLArgumentDescriptor

+ (MTLArgumentDescriptor *)argumentDescriptor {
    MTLArgumentDescriptor *desc = [[MTLArgumentDescriptor alloc] init];
    desc->_arrayLength = 1;
    return desc;
}

- (NSUInteger)index { return _index; }
- (void)setIndex:(NSUInteger)index { _index = index; }
- (MTLDataType)dataType { return _dataType; }
- (void)setDataType:(MTLDataType)dataType { _dataType = dataType; }
- (NSUInteger)arrayLength { return _arrayLength; }
- (void)setArrayLength:(NSUInteger)arrayLength { _arrayLength = arrayLength; }

@end

// Flush an argument encoder's pending PSB encodes into a
// command block: one GMEntryEncodePsbSlot per pending
// slot. Called when the destination argument buffer is
// bound to a command encoder, so encode entries precede
// the bind entry in block order.
static void gm_flush_argument_encoder(MTLCommandBuffer *cb, MTLBuffer *buffer) {
    if (!buffer || !buffer->_argumentEncoder) {
        return;
    }
    MTLArgumentEncoder *enc = buffer->_argumentEncoder;
    if (!enc->_destination || enc->_pendingCount == 0) {
        return;
    }
    for (NSUInteger i = 0; i < enc->_pendingCount; i++) {
        NSUInteger index = enc->_pendingIndexes[i];
        NSUInteger slotOffset = 0;
        for (NSUInteger d = 0; d < enc->_descriptorCount; d++) {
            if (enc->_indexes[d] == index) {
                slotOffset = enc->_destinationOffset + enc->_offsets[d]
                    + 8 * enc->_pendingElements[i];
                break;
            }
        }
        unsigned char payload[40];
        unsigned long long argbuf = enc->_destination->_hostId;
        unsigned long long slot = (unsigned long long)slotOffset;
        unsigned long long target = enc->_pendingTargets[i];
        unsigned long long targetOffset = enc->_pendingOffsets[i];
        unsigned int idx = (unsigned int)index;
        gm_memcpy(payload, &argbuf, 8);
        gm_memcpy(payload + 8, &slot, 8);
        gm_memcpy(payload + 16, &target, 8);
        gm_memcpy(payload + 24, &targetOffset, 8);
        gm_memcpy(payload + 32, &idx, 4);
        gm_memset(payload + 36, 0, 4);
        gm_block_entry(cb, GMEntryEncodePsbSlot, payload, 40);
    }
    enc->_pendingCount = 0;
}

static void gm_use_resource(MTLCommandBuffer *cb, id resource, MTLResourceUsage usage) {
    unsigned long long id = 0;
    unsigned int kind = 0;
    if ([resource isKindOfClass:[MTLTexture class]]) {
        id = ((MTLTexture *)resource)->_hostId;
        kind = 1;
    } else if ([resource isKindOfClass:[MTLBuffer class]]) {
        id = ((MTLBuffer *)resource)->_hostId;
        kind = 0;
    } else {
        return;
    }
    unsigned char payload[16];
    unsigned int u = (unsigned int)usage;
    gm_memcpy(payload, &id, 8);
    gm_memcpy(payload + 8, &u, 4);
    gm_memcpy(payload + 12, &kind, 4);
    gm_block_entry(cb, GMEntryUseResource, payload, 16);
}

static void gm_record_psb(MTLArgumentEncoder *enc, MTLBuffer *buffer,
                          NSUInteger offset, NSUInteger index, NSUInteger element) {
    if (!buffer || enc->_pendingCount >= 64) {
        return;
    }
    enc->_pendingTargets[enc->_pendingCount] = buffer->_hostId;
    enc->_pendingOffsets[enc->_pendingCount] = (unsigned long long)offset;
    enc->_pendingIndexes[enc->_pendingCount] = index;
    enc->_pendingElements[enc->_pendingCount] = element;
    enc->_pendingCount += 1;
}

static void gm_write_handle(MTLArgumentEncoder *enc, unsigned long long handle,
                            NSUInteger index) {
    if (!enc->_destination || !enc->_destination->_storage) {
        return;
    }
    NSUInteger slot = enc->_destinationOffset + [enc offsetForIndex:index];
    if (slot + 8 <= enc->_destination->_length) {
        gm_memcpy((unsigned char *)enc->_destination->_storage + slot, &handle, 8);
    }
}

@implementation MTLArgumentEncoder

- (NSUInteger)encodedLength { return _encodedLength; }
- (NSUInteger)alignment { return 16; }
- (MTLDevice *)device { return _device; }

- (NSUInteger)offsetForIndex:(NSUInteger)index {
    for (NSUInteger d = 0; d < _descriptorCount; d++) {
        if (_indexes[d] == index) {
            return _offsets[d];
        }
    }
    return 0;
}

- (void)setArgumentBuffer:(MTLBuffer *)buffer offset:(NSUInteger)offset {
    _destination = buffer;
    _destinationOffset = offset;
    if (buffer) {
        buffer->_argumentEncoder = self;
    }
}

- (void)setBuffer:(MTLBuffer *)buffer offset:(NSUInteger)offset atIndex:(NSUInteger)index {
    gm_record_psb(self, buffer, offset, index, 0);
}

- (void)setBuffer:(MTLBuffer *)buffer
           offset:(NSUInteger)offset
          atIndex:(NSUInteger)index
        atElement:(NSUInteger)element {
    gm_record_psb(self, buffer, offset, index, element);
}

- (void)setArgumentBuffer:(MTLBuffer *)buffer
                   offset:(NSUInteger)offset
                  atIndex:(NSUInteger)index {
    // A nested argument buffer encodes its device
    // address, like a buffer pointer slot.
    gm_record_psb(self, buffer, offset, index, 0);
}

- (void)setTexture:(MTLTexture *)texture atIndex:(NSUInteger)index {
    gm_write_handle(self, texture ? texture->_hostId : 0, index);
}

- (void)setSamplerState:(MTLSamplerState *)sampler atIndex:(NSUInteger)index {
    (void)sampler;
    // Sampler state is fixed (nearest, clamp-to-edge) in
    // this subset; the slot carries the fixed handle.
    gm_write_handle(self, 1, index);
}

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

- (void)replaceRegion:(MTLRegion)region
          mipmapLevel:(NSUInteger)level
            withBytes:(const void *)bytes
          bytesPerRow:(NSUInteger)bytesPerRow {
    (void)level;
    if (!bytes || _hostId == 0) {
        return;
    }
    unsigned long long origin = (unsigned long long)region.origin.x
        | ((unsigned long long)region.origin.y << 32);
    unsigned long long size = (unsigned long long)region.size.width
        | ((unsigned long long)region.size.height << 32);
    IOSGuestMetalBridge(GMOpTextureUpload, (long)_hostId, (long)bytes,
                        (long)bytesPerRow, (long)origin, (long)size, 0);
}

@end

@implementation MTLSamplerDescriptor
@end

@implementation MTLSamplerState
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

- (id)init {
    self = [super init];
    if (!self) {
        return nil;
    }
    _sourceRGBBlendFactor = MTLBlendFactorOne;
    _destinationRGBBlendFactor = MTLBlendFactorZero;
    _sourceAlphaBlendFactor = MTLBlendFactorOne;
    _destinationAlphaBlendFactor = MTLBlendFactorZero;
    _rgbBlendOperation = MTLBlendOperationAdd;
    _alphaBlendOperation = MTLBlendOperationAdd;
    return self;
}

- (MTLPixelFormat)pixelFormat { return _pixelFormat; }
- (void)setPixelFormat:(MTLPixelFormat)format { _pixelFormat = format; }
- (BOOL)blendingEnabled { return _blendingEnabled; }
- (void)setBlendingEnabled:(BOOL)enabled { _blendingEnabled = enabled; }
- (MTLBlendFactor)sourceRGBBlendFactor { return _sourceRGBBlendFactor; }
- (void)setSourceRGBBlendFactor:(MTLBlendFactor)factor { _sourceRGBBlendFactor = factor; }
- (MTLBlendFactor)destinationRGBBlendFactor { return _destinationRGBBlendFactor; }
- (void)setDestinationRGBBlendFactor:(MTLBlendFactor)factor { _destinationRGBBlendFactor = factor; }
- (MTLBlendFactor)sourceAlphaBlendFactor { return _sourceAlphaBlendFactor; }
- (void)setSourceAlphaBlendFactor:(MTLBlendFactor)factor { _sourceAlphaBlendFactor = factor; }
- (MTLBlendFactor)destinationAlphaBlendFactor { return _destinationAlphaBlendFactor; }
- (void)setDestinationAlphaBlendFactor:(MTLBlendFactor)factor { _destinationAlphaBlendFactor = factor; }
- (MTLBlendOperation)rgbBlendOperation { return _rgbBlendOperation; }
- (void)setRgbBlendOperation:(MTLBlendOperation)operation { _rgbBlendOperation = operation; }
- (MTLBlendOperation)alphaBlendOperation { return _alphaBlendOperation; }
- (void)setAlphaBlendOperation:(MTLBlendOperation)operation { _alphaBlendOperation = operation; }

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

@implementation MTLRenderPassDepthAttachmentDescriptor

- (id)init {
    self = [super init];
    if (!self) {
        return nil;
    }
    _clearDepth = 1.0;
    return self;
}

- (MTLTexture *)texture { return _texture; }
- (void)setTexture:(MTLTexture *)texture { _texture = texture; }
- (MTLLoadAction)loadAction { return _loadAction; }
- (void)setLoadAction:(MTLLoadAction)action { _loadAction = action; }
- (MTLStoreAction)storeAction { return _storeAction; }
- (void)setStoreAction:(MTLStoreAction)action { _storeAction = action; }
- (double)clearDepth { return _clearDepth; }
- (void)setClearDepth:(double)depth { _clearDepth = depth; }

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
    _depthAttachment = [[MTLRenderPassDepthAttachmentDescriptor alloc] init];
    return self;
}

- (MTLRenderPassColorAttachmentDescriptorArray *)colorAttachments { return _colorAttachments; }
- (MTLRenderPassDepthAttachmentDescriptor *)depthAttachment { return _depthAttachment; }

@end

// --- Command encoder ----------------------------------------------------

@implementation MTLRenderCommandEncoder

- (void)setRenderPipelineState:(MTLRenderPipelineState *)state {
    gm_block_u64(_commandBuffer, GMEntrySetPipeline, state ? state->_hostId : 0);
}

- (void)setVertexBuffer:(MTLBuffer *)buffer offset:(NSUInteger)offset atIndex:(NSUInteger)index {
    gm_flush_argument_encoder(_commandBuffer, buffer);
    unsigned char payload[24];
    unsigned long long id = buffer ? buffer->_hostId : 0;
    unsigned long long off = (unsigned long long)offset;
    unsigned int idx = (unsigned int)index;
    gm_memcpy(payload, &id, 8);
    gm_memcpy(payload + 8, &off, 8);
    gm_memcpy(payload + 16, &idx, 4);
    gm_memset(payload + 20, 0, 4);
    gm_block_entry(_commandBuffer, GMEntrySetVertexBuffer, payload, 20);
}

- (void)setVertexBytes:(const void *)bytes length:(NSUInteger)length atIndex:(NSUInteger)index {
    gm_block_reserve(_commandBuffer, 8 + 8 + length + 8);
    unsigned char header[8];
    unsigned int idx = (unsigned int)index;
    unsigned int len = (unsigned int)length;
    gm_memcpy(header, &idx, 4);
    gm_memcpy(header + 4, &len, 4);
    // Two-part entry: header then bytes, one entry.
    NSUInteger total = 8 + 8 + length;
    NSUInteger padded = (total + 7) & ~(NSUInteger)7;
    gm_block_reserve(_commandBuffer, padded);
    if (!_commandBuffer->_block) {
        return;
    }
    unsigned char *p = _commandBuffer->_block + _commandBuffer->_blockLength;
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
    _commandBuffer->_blockLength += padded;
    _commandBuffer->_entryCount += 1;
}

- (void)setFragmentBuffer:(MTLBuffer *)buffer offset:(NSUInteger)offset atIndex:(NSUInteger)index {
    gm_flush_argument_encoder(_commandBuffer, buffer);
    unsigned char payload[24];
    unsigned long long id = buffer ? buffer->_hostId : 0;
    unsigned long long off = (unsigned long long)offset;
    unsigned int idx = (unsigned int)index;
    gm_memcpy(payload, &id, 8);
    gm_memcpy(payload + 8, &off, 8);
    gm_memcpy(payload + 16, &idx, 4);
    gm_memset(payload + 20, 0, 4);
    gm_block_entry(_commandBuffer, GMEntrySetFragmentBuffer, payload, 20);
}

- (void)setFragmentBytes:(const void *)bytes length:(NSUInteger)length atIndex:(NSUInteger)index {
    NSUInteger total = 8 + 8 + length;
    NSUInteger padded = (total + 7) & ~(NSUInteger)7;
    gm_block_reserve(_commandBuffer, padded);
    if (!_commandBuffer->_block) {
        return;
    }
    unsigned char *p = _commandBuffer->_block + _commandBuffer->_blockLength;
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
    _commandBuffer->_blockLength += padded;
    _commandBuffer->_entryCount += 1;
}

- (void)setFragmentTexture:(MTLTexture *)texture atIndex:(NSUInteger)index {
    unsigned char payload[16];
    unsigned long long id = texture ? texture->_hostId : 0;
    unsigned int idx = (unsigned int)index;
    gm_memcpy(payload, &id, 8);
    gm_memcpy(payload + 8, &idx, 4);
    gm_memset(payload + 12, 0, 4);
    gm_block_entry(_commandBuffer, GMEntrySetFragmentTexture, payload, 12);
}

- (void)setFragmentSamplerState:(MTLSamplerState *)sampler atIndex:(NSUInteger)index {
    (void)sampler;
    unsigned int idx = (unsigned int)index;
    gm_block_entry(_commandBuffer, GMEntrySetFragmentSampler, &idx, 4);
}

- (void)setDepthStencilState:(MTLDepthStencilState *)state {
    unsigned char payload[8];
    unsigned int compare = state ? (unsigned int)state->_depthCompareFunction
                                 : (unsigned int)MTLCompareFunctionAlways;
    unsigned int write = state && state->_depthWriteEnabled ? 1 : 0;
    gm_memcpy(payload, &compare, 4);
    gm_memcpy(payload + 4, &write, 4);
    gm_block_entry(_commandBuffer, GMEntrySetDepthState, payload, 8);
}

- (void)drawIndexedPrimitives:(MTLPrimitiveType)primitiveType
                   indexCount:(NSUInteger)indexCount
                    indexType:(MTLIndexType)indexType
                  indexBuffer:(MTLBuffer *)indexBuffer
            indexBufferOffset:(NSUInteger)indexBufferOffset {
    unsigned char payload[32];
    unsigned int prim = (unsigned int)primitiveType;
    unsigned int count = (unsigned int)indexCount;
    unsigned int type = (unsigned int)indexType;
    unsigned long long id = indexBuffer ? indexBuffer->_hostId : 0;
    unsigned long long off = (unsigned long long)indexBufferOffset;
    gm_memcpy(payload, &prim, 4);
    gm_memcpy(payload + 4, &count, 4);
    gm_memcpy(payload + 8, &type, 4);
    gm_memset(payload + 12, 0, 4);
    gm_memcpy(payload + 16, &id, 8);
    gm_memcpy(payload + 24, &off, 8);
    gm_block_entry(_commandBuffer, GMEntryDrawIndexed, payload, 32);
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
    gm_block_entry(_commandBuffer, GMEntryDraw, payload, 12);
}

- (void)useResource:(id)resource usage:(MTLResourceUsage)usage {
    gm_use_resource(_commandBuffer, resource, usage);
}

- (void)endEncoding {
    if (_ended) {
        return;
    }
    _ended = YES;
    gm_block_entry(_commandBuffer, GMEntryEndPass, (void *)0, 0);
}

@end

// --- Compute encoder ----------------------------------------------------

@implementation MTLComputePipelineState

- (MTLDevice *)device { return _device; }

@end

@implementation MTLComputeCommandEncoder

- (void)setComputePipelineState:(MTLComputePipelineState *)state {
    gm_block_u64(_commandBuffer, GMEntrySetComputePipeline, state ? state->_hostId : 0);
}

- (void)setBuffer:(MTLBuffer *)buffer offset:(NSUInteger)offset atIndex:(NSUInteger)index {
    gm_flush_argument_encoder(_commandBuffer, buffer);
    unsigned char payload[24];
    unsigned long long id = buffer ? buffer->_hostId : 0;
    unsigned long long off = (unsigned long long)offset;
    unsigned int idx = (unsigned int)index;
    gm_memcpy(payload, &id, 8);
    gm_memcpy(payload + 8, &off, 8);
    gm_memcpy(payload + 16, &idx, 4);
    gm_memset(payload + 20, 0, 4);
    gm_block_entry(_commandBuffer, GMEntrySetComputeBuffer, payload, 20);
}

- (void)useResource:(id)resource usage:(MTLResourceUsage)usage {
    gm_use_resource(_commandBuffer, resource, usage);
}

- (void)dispatchThreadgroups:(MTLSize)threadgroups
       threadsPerThreadgroup:(MTLSize)threadsPerThreadgroup {
    unsigned int dims[6];
    dims[0] = (unsigned int)threadgroups.width;
    dims[1] = (unsigned int)threadgroups.height;
    dims[2] = (unsigned int)threadgroups.depth;
    dims[3] = (unsigned int)threadsPerThreadgroup.width;
    dims[4] = (unsigned int)threadsPerThreadgroup.height;
    dims[5] = (unsigned int)threadsPerThreadgroup.depth;
    gm_block_entry(_commandBuffer, GMEntryDispatch, dims, 24);
}

- (void)endEncoding {
    if (_ended) {
        return;
    }
    _ended = YES;
    gm_block_entry(_commandBuffer, GMEntryEndCompute, (void *)0, 0);
}

@end

// --- Command buffer -----------------------------------------------------

@protocol GMDrawable
- (unsigned long long)gm_hostId;
@end

@implementation MTLCommandBuffer

// Reserve the 16-byte block header once; entries follow.
- (void)gm_ensureBlock {
    if (_blockLength == 0) {
        gm_block_reserve(self, 16);
        _blockLength = 16;
    }
}

- (MTLRenderCommandEncoder *)renderCommandEncoderWithDescriptor:(MTLRenderPassDescriptor *)descriptor {
    MTLRenderCommandEncoder *encoder = [[MTLRenderCommandEncoder alloc] init];
    encoder->_commandBuffer = self;
    _encoder = encoder;
    [self gm_ensureBlock];
    // Begin pass from color attachment 0 + depth attachment.
    MTLRenderPassColorAttachmentDescriptor *att =
        [[descriptor colorAttachments] objectAtIndexedSubscript:0];
    MTLRenderPassDepthAttachmentDescriptor *datt = [descriptor depthAttachment];
    unsigned char payload[44];
    unsigned long long tex = att->_texture ? att->_texture->_hostId : 0;
    unsigned int load = (unsigned int)att->_loadAction;
    float clear[4];
    clear[0] = (float)att->_clearColor.red;
    clear[1] = (float)att->_clearColor.green;
    clear[2] = (float)att->_clearColor.blue;
    clear[3] = (float)att->_clearColor.alpha;
    unsigned long long dtex = datt->_texture ? datt->_texture->_hostId : 0;
    unsigned int dload = (unsigned int)datt->_loadAction;
    float clearDepth = (float)datt->_clearDepth;
    gm_memcpy(payload, &tex, 8);
    gm_memcpy(payload + 8, &load, 4);
    gm_memcpy(payload + 12, clear, 16);
    gm_memcpy(payload + 28, &dtex, 8);
    gm_memcpy(payload + 36, &dload, 4);
    gm_memcpy(payload + 40, &clearDepth, 4);
    gm_block_entry(self, GMEntryBeginPass, payload, 44);
    return encoder;
}

- (MTLComputeCommandEncoder *)computeCommandEncoder {
    MTLComputeCommandEncoder *encoder = [[MTLComputeCommandEncoder alloc] init];
    encoder->_commandBuffer = self;
    _computeEncoder = encoder;
    [self gm_ensureBlock];
    gm_block_entry(self, GMEntryBeginCompute, (void *)0, 0);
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
    if (!_encoder && !_computeEncoder) {
        _status = MTLCommandBufferStatusError;
        return;
    }
    if (_encoder) {
        [_encoder endEncoding];
    }
    if (_computeEncoder) {
        [_computeEncoder endEncoding];
    }
    if (_presentDrawableId != 0) {
        gm_block_u64(self, GMEntryPresent, _presentDrawableId);
    }
    // Finalize the header.
    unsigned int magic = 0x314C544D;
    unsigned int version = 1;
    unsigned int count = (unsigned int)_entryCount;
    unsigned int total = (unsigned int)_blockLength;
    gm_memcpy(_block, &magic, 4);
    gm_memcpy(_block + 4, &version, 4);
    gm_memcpy(_block + 8, &count, 4);
    gm_memcpy(_block + 12, &total, 4);
    long code = IOSGuestMetalBridge(GMOpCommit, (long)_queue->_hostId,
                                    (long)_block, (long)total, 0, 0, 0);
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
    // Blend state from color attachment 0.
    MTLRenderPipelineColorAttachmentDescriptor *att =
        [[descriptor colorAttachments] objectAtIndexedSubscript:0];
    if (att && att->_blendingEnabled) {
        unsigned long long packed = 1
            | ((unsigned long long)att->_sourceRGBBlendFactor << 8)
            | ((unsigned long long)att->_destinationRGBBlendFactor << 16)
            | ((unsigned long long)att->_sourceAlphaBlendFactor << 24)
            | ((unsigned long long)att->_destinationAlphaBlendFactor << 32)
            | ((unsigned long long)att->_rgbBlendOperation << 40)
            | ((unsigned long long)att->_alphaBlendOperation << 48);
        long bcode = IOSGuestMetalBridge(GMOpPipelineBlend, hostId,
                                         (long)packed, 0, 0, 0, 0);
        if (bcode != 0) {
            if (error) {
                *error = gm_last_error();
            }
            return nil;
        }
    }
    return state;
}

- (MTLSamplerState *)newSamplerStateWithDescriptor:(MTLSamplerDescriptor *)descriptor {
    (void)descriptor;
    return [[MTLSamplerState alloc] init];
}

- (MTLComputePipelineState *)newComputePipelineStateWithFunction:(MTLFunction *)function
                                                           error:(NSError **)error {
    if (!function || !function->_library) {
        if (error) {
            *error = gm_error(@"compute pipeline needs a kernel function");
        }
        return nil;
    }
    const char *name = [[function name] UTF8String];
    long hostId = IOSGuestMetalBridge(GMOpComputePipelineCreate, (long)_hostId,
                                  (long)function->_library->_hostId,
                                  (long)name, (long)strlen(name), 0, 0);
    if (hostId == 0) {
        if (error) {
            *error = gm_last_error();
        }
        return nil;
    }
    MTLComputePipelineState *state = [[MTLComputePipelineState alloc] init];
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
    MTLDepthStencilState *state = [[MTLDepthStencilState alloc] init];
    if (descriptor) {
        state->_depthCompareFunction = descriptor->_depthCompareFunction;
        state->_depthWriteEnabled = descriptor->_depthWriteEnabled;
    }
    return state;
}

- (BOOL)supportsFamily:(NSInteger)family {
    (void)family;
    return NO;
}

- (MTLArgumentBuffersTier)argumentBuffersSupport {
    long tier = IOSGuestMetalBridge(GMOpDeviceInfo, (long)_hostId, 1, 0, 0, 0, 0);
    return tier == 2 ? MTLArgumentBuffersTier2 : MTLArgumentBuffersTier1;
}

- (MTLArgumentEncoder *)newArgumentEncoderWithArguments:(NSArray *)arguments {
    if (!arguments || [arguments count] == 0 || [arguments count] > 32) {
        return nil;
    }
    MTLArgumentEncoder *encoder = [[MTLArgumentEncoder alloc] init];
    encoder->_device = self;
    NSUInteger count = [arguments count];
    for (NSUInteger i = 0; i < count; i++) {
        MTLArgumentDescriptor *desc = [arguments objectAtIndex:i];
        encoder->_indexes[i] = desc->_index;
        encoder->_dataTypes[i] = desc->_dataType;
        encoder->_arrayLengths[i] = desc->_arrayLength ? desc->_arrayLength : 1;
    }
    encoder->_descriptorCount = count;
    // Layout in index order (insertion sort by index):
    // every slot in this subset is an 8-byte address or
    // handle, elements consecutive, total rounds to 16.
    for (NSUInteger i = 1; i < count; i++) {
        NSUInteger idx = encoder->_indexes[i];
        MTLDataType type = encoder->_dataTypes[i];
        NSUInteger len = encoder->_arrayLengths[i];
        NSUInteger j = i;
        while (j > 0 && encoder->_indexes[j - 1] > idx) {
            encoder->_indexes[j] = encoder->_indexes[j - 1];
            encoder->_dataTypes[j] = encoder->_dataTypes[j - 1];
            encoder->_arrayLengths[j] = encoder->_arrayLengths[j - 1];
            j -= 1;
        }
        encoder->_indexes[j] = idx;
        encoder->_dataTypes[j] = type;
        encoder->_arrayLengths[j] = len;
    }
    NSUInteger cursor = 0;
    for (NSUInteger i = 0; i < count; i++) {
        cursor = (cursor + 7) & ~(NSUInteger)7;
        encoder->_offsets[i] = cursor;
        cursor += 8 * encoder->_arrayLengths[i];
    }
    encoder->_encodedLength = (cursor + 15) & ~(NSUInteger)15;
    return encoder;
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
