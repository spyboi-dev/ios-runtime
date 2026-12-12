//! Metal round 4: blit and render command encoders, device
//! feature sets, and `MTLLibrary`.
//!
//! The encoders borrow a `MTLCommandBuffer` and do two things
//! at once: they perform the operation on the host resource
//! (a buffer copy really copies the bytes, a blit really moves
//! the pixels) and they record the matching translated Vulkan
//! command, so a capture replay sees the same command list a
//! real encode would produce. `MTLLibrary` compiles MSL subset
//! source to real SPIR-V at runtime through the existing
//! compiler and validates both modules.

use super::textures::{MTLRegion, StagingPool, TextureError};
use super::{
    compile_msl_to_spirv, validate_spirv, ArgumentResourceRef, MTLArgumentEncoder, MTLBuffer,
    MTLCommandBuffer, MTLHeap, MTLRenderPassDescriptor, MTLRenderPipelineState,
    MTLResourceUsage, MTLTexture, MetalError, VulkanCommand,
};
use super::capture::HeapAllocationKind;
use super::msl::{MslError, MslProgram, Stage};
use super::spirv::CompiledShaders;

/// A compiled shader function: its name, stage, and SPIR-V
/// words.
#[derive(Debug, Clone)]
pub struct MTLFunction {
    pub name: String,
    pub stage: Stage,
    pub spirv: Vec<u32>,
}

/// A shader library: MSL subset source parsed and compiled to
/// SPIR-V at runtime. Both modules are validated on load.
#[derive(Debug, Clone)]
pub struct MTLLibrary {
    source: String,
    program: MslProgram,
    compiled: CompiledShaders,
}

impl MTLLibrary {
    pub fn new(source: &str) -> Result<Self, MslError> {
        let program = MslProgram::parse(source)?;
        let compiled = compile_msl_to_spirv(&program)
            .map_err(|e| MslError::Parse(format!("SPIR-V compile failed: {e}")))?;
        validate_spirv(&compiled.vertex)
            .map_err(|e| MslError::Parse(format!("vertex SPIR-V invalid: {e}")))?;
        validate_spirv(&compiled.fragment)
            .map_err(|e| MslError::Parse(format!("fragment SPIR-V invalid: {e}")))?;
        Ok(Self {
            source: source.to_string(),
            program,
            compiled,
        })
    }

    /// Ingest a precompiled `.metallib` container: MTLB
    /// parse, bitcode wrapper extraction, and the Air
    /// metadata census. The MSL source path (`new`) is
    /// unchanged. Extracted functions refuse SPIR-V
    /// compilation typed until AIR emission lands.
    pub fn from_metallib(
        bytes: &[u8],
    ) -> Result<super::metallib::MetallibLibrary, super::metallib::MetallibError> {
        super::metallib::parse_metallib(bytes)
    }

    pub fn function_names(&self) -> Vec<String> {
        vec![
            self.program.vertex.name.clone(),
            self.program.fragment.name.clone(),
        ]
    }

    /// The compiled function for `name`, or `None` when the
    /// library has no function by that name.
    pub fn make_function(&self, name: &str) -> Option<MTLFunction> {
        if name == self.program.vertex.name {
            Some(MTLFunction {
                name: name.to_string(),
                stage: Stage::Vertex,
                spirv: self.compiled.vertex.clone(),
            })
        } else if name == self.program.fragment.name {
            Some(MTLFunction {
                name: name.to_string(),
                stage: Stage::Fragment,
                spirv: self.compiled.fragment.clone(),
            })
        } else {
            None
        }
    }

    pub fn vertex_spirv(&self) -> &[u32] {
        &self.compiled.vertex
    }

    pub fn fragment_spirv(&self) -> &[u32] {
        &self.compiled.fragment
    }

    pub fn source(&self) -> &str {
        &self.source
    }
}

/// A blit encoder: copies and fills between buffers and
/// textures. Each call performs the operation on the host
/// resource and records the translated command.
#[derive(Debug)]
pub struct MTLBlitCommandEncoder<'a> {
    buffer: &'a mut MTLCommandBuffer,
    ended: bool,
}

impl<'a> MTLBlitCommandEncoder<'a> {
    pub fn new(buffer: &'a mut MTLCommandBuffer) -> Self {
        buffer.note_encoder_opened();
        Self {
            buffer,
            ended: false,
        }
    }

    pub fn copy_buffer_to_buffer(
        &mut self,
        src: &MTLBuffer,
        src_offset: usize,
        dst: &mut MTLBuffer,
        dst_offset: usize,
        size: usize,
    ) -> Result<(), MetalError> {
        let end = src_offset.checked_add(size).ok_or(MetalError::OutOfBounds {
            offset: src_offset,
            length: src.length,
        })?;
        if end > src.length {
            return Err(MetalError::OutOfBounds {
                offset: src_offset,
                length: src.length,
            });
        }
        let bytes = src.contents()[src_offset..end].to_vec();
        dst.write(dst_offset, &bytes)?;
        self.buffer.note_buffer_placement(src);
        self.buffer.note_buffer_placement(dst);
        if let Some(range) = src.shared_subrange(src_offset, size) {
            self.buffer.record_shared_read(range);
        }
        if let Some(range) = dst.shared_subrange(dst_offset, size) {
            self.buffer.record_shared_write(range);
        }
        self.buffer.record_translated(VulkanCommand::CopyBuffer {
            src_buffer: src.id,
            dst_buffer: dst.id,
            size: size as u64,
        });
        Ok(())
    }

    pub fn fill_buffer(
        &mut self,
        buffer: &mut MTLBuffer,
        offset: usize,
        length: usize,
        value: u8,
    ) -> Result<(), MetalError> {
        buffer.write(offset, &vec![value; length])?;
        self.buffer.note_buffer_placement(buffer);
        if let Some(range) = buffer.shared_subrange(offset, length) {
            self.buffer.record_shared_write(range);
        }
        self.buffer.record_translated(VulkanCommand::FillBuffer {
            buffer_id: buffer.id,
            value,
            length,
        });
        Ok(())
    }

    pub fn copy_buffer_to_texture(
        &mut self,
        src: &MTLBuffer,
        dst: &mut MTLTexture,
    ) -> Result<(), MetalError> {
        let bytes = src.contents().to_vec();
        dst.write_raw(&bytes)?;
        self.buffer.note_buffer_placement(src);
        self.buffer.note_texture_placement(dst);
        if let Some(range) = src.shared_range() {
            self.buffer.record_shared_read(range);
        }
        if let Some(range) = dst.shared_range() {
            self.buffer.record_shared_write(range);
        }
        self.buffer.record_translated(VulkanCommand::CopyBufferToImage {
            buffer_id: src.id,
            image_id: dst.id,
        });
        Ok(())
    }

    pub fn copy_texture_to_texture(
        &mut self,
        src: &MTLTexture,
        dst: &mut MTLTexture,
    ) -> Result<(), MetalError> {
        if src.width != dst.width || src.height != dst.height {
            return Err(MetalError::InvalidSize {
                length: (src.width as usize) * (src.height as usize),
            });
        }
        let bytes = src.raw_pixels().to_vec();
        dst.write_raw(&bytes)?;
        self.buffer.note_texture_placement(src);
        self.buffer.note_texture_placement(dst);
        if let Some(range) = src.shared_range() {
            self.buffer.record_shared_read(range);
        }
        if let Some(range) = dst.shared_range() {
            self.buffer.record_shared_write(range);
        }
        self.buffer.record_translated(VulkanCommand::CopyTexture {
            src_texture: src.id,
            dst_texture: dst.id,
        });
        Ok(())
    }

    /// Declare a resource resident for the command buffer
    /// (`useResource:usage:`). Argument-buffer resources are
    /// not resident until declared; see
    /// `use_argument_buffer_resources`.
    pub fn use_resource(&mut self, resource: ArgumentResourceRef, usage: MTLResourceUsage) {
        self.buffer.use_resource(resource, usage);
    }

    /// Declare every allocation in a heap resident
    /// (`useHeap:`).
    pub fn use_heap(&mut self, heap: &MTLHeap, usage: MTLResourceUsage) {
        use_heap_resources(self.buffer, heap, usage);
    }

    /// Declare every resource an argument encoder has bound
    /// resident, the declaration Metal requires before an
    /// argument buffer's resources can be used.
    pub fn use_argument_buffer_resources(
        &mut self,
        encoder: &MTLArgumentEncoder,
        usage: MTLResourceUsage,
    ) {
        for resource in encoder.encoded_resources() {
            self.buffer.use_resource(resource, usage);
        }
    }

    /// Record a Managed-storage synchronize for `texture`
    /// and reconcile its CPU copy.
    pub fn synchronize_texture(&mut self, texture: &mut MTLTexture) {
        texture.synchronize();
        self.buffer.record_translated(VulkanCommand::SynchronizeTexture {
            texture_id: texture.id,
        });
    }

    /// Upload CPU bytes into a texture region through the
    /// staging pool, recording the staging copy. Private and
    /// Memoryless textures refuse typed and record nothing.
    pub fn upload_via_staging(
        &mut self,
        pool: &StagingPool,
        texture: &mut MTLTexture,
        region: MTLRegion,
        bytes: &[u8],
        bytes_per_row: usize,
    ) -> Result<(), TextureError> {
        texture.replace_region_via_staging(pool, region, bytes, bytes_per_row)?;
        self.buffer.note_texture_placement(texture);
        if let Some(range) = texture.shared_region_range(region) {
            self.buffer.record_shared_write(range);
        }
        self.buffer.record_translated(VulkanCommand::StagingCopy {
            texture_id: texture.id,
            upload: true,
            size: bytes.len() as u64,
        });
        Ok(())
    }

    /// Read a texture region back through the staging pool,
    /// recording the staging copy.
    pub fn readback_via_staging(
        &mut self,
        pool: &StagingPool,
        texture: &MTLTexture,
        region: MTLRegion,
        out: &mut [u8],
        bytes_per_row: usize,
    ) -> Result<(), TextureError> {
        texture.get_bytes_via_staging(pool, region, out, bytes_per_row)?;
        self.buffer.note_texture_placement(texture);
        if let Some(range) = texture.shared_region_range(region) {
            self.buffer.record_shared_read(range);
        }
        self.buffer.record_translated(VulkanCommand::StagingCopy {
            texture_id: texture.id,
            upload: false,
            size: out.len() as u64,
        });
        Ok(())
    }

    /// Coherence queries, forwarded to the command buffer.
    /// While this encoder is open they answer conservatively.
    pub fn reads_unbound(&self) -> bool {
        self.buffer.reads_unbound()
    }

    pub fn writes_unbound(&self) -> bool {
        self.buffer.writes_unbound()
    }

    pub fn wrote_block(&self, id: super::coherence::SharedBlockId) -> bool {
        self.buffer.wrote_block(id)
    }

    pub fn declare_read_block(&mut self, id: super::coherence::SharedBlockId) {
        self.buffer.declare_read_block(id);
    }

    /// End encoding. The commands are already recorded; this
    /// marks the encoder finished and closes it for
    /// coherence purposes.
    pub fn end_encoding(&mut self) {
        if !self.ended {
            self.ended = true;
            self.buffer.note_encoder_closed();
        }
    }

    pub fn is_ended(&self) -> bool {
        self.ended
    }
}

fn use_heap_resources(buffer: &mut MTLCommandBuffer, heap: &MTLHeap, usage: MTLResourceUsage) {
    for allocation in heap.allocations() {
        // Heap placements resolve coherence to the heap block:
        // a texture placed directly in a Shared heap block
        // records writes against that block at its offset.
        if let Some(range) = heap.shared_range(allocation.id) {
            buffer.declare_shared_placement(allocation.id, range);
        }
        let resource = match allocation.kind {
            HeapAllocationKind::Buffer => ArgumentResourceRef::Buffer {
                id: allocation.id,
                offset: 0,
            },
            HeapAllocationKind::Texture => ArgumentResourceRef::Texture { id: allocation.id },
        };
        buffer.use_resource(resource, usage);
    }
}

/// A render encoder: pipeline state, viewport, scissor, and
/// draw calls inside one render pass. The pass begins when the
/// encoder is created and ends with `end_encoding`.
#[derive(Debug)]
pub struct MTLRenderCommandEncoder<'a> {
    buffer: &'a mut MTLCommandBuffer,
    ended: bool,
}

impl<'a> MTLRenderCommandEncoder<'a> {
    pub fn new(buffer: &'a mut MTLCommandBuffer, descriptor: &MTLRenderPassDescriptor) -> Self {
        buffer.begin_render_pass(descriptor);
        Self {
            buffer,
            ended: false,
        }
    }

    pub fn set_render_pipeline_state(&mut self, pipeline: &MTLRenderPipelineState) {
        self.buffer.set_render_pipeline(pipeline);
    }

    pub fn set_viewport(&mut self, x: f32, y: f32, width: f32, height: f32) {
        self.buffer.record_translated(VulkanCommand::SetViewport {
            x,
            y,
            width,
            height,
        });
    }

    pub fn set_scissor_rect(&mut self, x: f32, y: f32, width: f32, height: f32) {
        self.buffer.record_translated(VulkanCommand::SetScissor {
            x,
            y,
            width,
            height,
        });
    }

    pub fn set_vertex_buffer(&mut self, buffer: &MTLBuffer) {
        self.buffer.set_vertex_buffer(buffer);
    }

    /// Bind a sampled texture for the fragment stage. A
    /// sampled texture is read-only for coherence: it joins
    /// the read set and invalidates nothing on completion.
    pub fn set_fragment_texture(&mut self, texture: &MTLTexture) {
        self.buffer.note_texture_placement(texture);
        if let Some(range) = texture.shared_range() {
            self.buffer.record_shared_read(range);
        }
    }

    pub fn draw_primitives(&mut self, vertex_count: u32) {
        self.buffer.draw_primitives(vertex_count);
    }

    pub fn draw_indexed_primitives(&mut self, index_count: u32, first_index: u32) {
        self.buffer.record_translated(VulkanCommand::DrawIndexed {
            index_count,
            first_index,
        });
    }

    /// Coherence queries, forwarded to the command buffer.
    /// While this encoder is open they answer conservatively.
    pub fn reads_unbound(&self) -> bool {
        self.buffer.reads_unbound()
    }

    pub fn writes_unbound(&self) -> bool {
        self.buffer.writes_unbound()
    }

    pub fn wrote_block(&self, id: super::coherence::SharedBlockId) -> bool {
        self.buffer.wrote_block(id)
    }

    pub fn declare_read_block(&mut self, id: super::coherence::SharedBlockId) {
        self.buffer.declare_read_block(id);
    }

    /// Declare a resource resident for the command buffer
    /// (`useResource:usage:`).
    pub fn use_resource(&mut self, resource: ArgumentResourceRef, usage: MTLResourceUsage) {
        self.buffer.use_resource(resource, usage);
    }

    /// Declare every allocation in a heap resident
    /// (`useHeap:`).
    pub fn use_heap(&mut self, heap: &MTLHeap, usage: MTLResourceUsage) {
        use_heap_resources(self.buffer, heap, usage);
    }

    /// Declare every resource an argument encoder has bound
    /// resident, the declaration Metal requires before an
    /// argument buffer's resources can be used.
    pub fn use_argument_buffer_resources(
        &mut self,
        encoder: &MTLArgumentEncoder,
        usage: MTLResourceUsage,
    ) {
        for resource in encoder.encoded_resources() {
            self.buffer.use_resource(resource, usage);
        }
    }

    pub fn end_encoding(&mut self) {
        self.buffer.end_render_pass();
        self.ended = true;
    }

    pub fn is_ended(&self) -> bool {
        self.ended
    }
}

/// One bound compute slot: the Shared range it touches, when
/// the bound resource lives in a Shared block, and whether
/// the kernel writes it.
#[derive(Debug, Clone, Copy)]
struct ComputeSlot {
    range: Option<super::coherence::SharedRange>,
    writable: bool,
}

/// A compute encoder: buffer and texture slots plus
/// dispatches. Slots record Shared reads and writes at
/// dispatch time (the write site), through each resource's
/// `shared_block()`: a slot bound to non-Shared memory binds
/// the dispatch without entering coherence tracking, and a
/// dispatch with no slots bound reads and writes unbound.
#[derive(Debug)]
pub struct MTLComputeCommandEncoder<'a> {
    buffer: &'a mut MTLCommandBuffer,
    slots: Vec<ComputeSlot>,
    ended: bool,
}

impl<'a> MTLComputeCommandEncoder<'a> {
    pub fn new(buffer: &'a mut MTLCommandBuffer) -> Self {
        buffer.note_encoder_opened();
        Self {
            buffer,
            slots: Vec::new(),
            ended: false,
        }
    }

    /// Bind a buffer slot. `writable` marks a storage slot
    /// the kernel writes; a read slot is a constant or input
    /// buffer.
    pub fn set_buffer(&mut self, buffer: &MTLBuffer, writable: bool) {
        self.buffer.note_buffer_placement(buffer);
        self.slots.push(ComputeSlot {
            range: buffer.shared_range(),
            writable,
        });
    }

    /// Bind a texture slot. `writable` marks a storage
    /// texture the kernel writes; a read slot is sampled.
    pub fn set_texture(&mut self, texture: &MTLTexture, writable: bool) {
        self.buffer.note_texture_placement(texture);
        self.slots.push(ComputeSlot {
            range: texture.shared_range(),
            writable,
        });
    }

    /// Dispatch threadgroups. Writable slots record Shared
    /// writes, read slots record reads; with no slots bound
    /// the dispatch reads and writes unbound.
    pub fn dispatch_threadgroups(&mut self, x: u32, y: u32, z: u32) {
        if self.slots.is_empty() {
            self.buffer.record_unbound_read();
            self.buffer.record_unbound_write();
        }
        for slot in &self.slots {
            if let Some(range) = slot.range {
                if slot.writable {
                    self.buffer.record_shared_write(range);
                } else {
                    self.buffer.record_shared_read(range);
                }
            }
        }
        self.buffer.record_translated(VulkanCommand::DispatchCompute {
            group_count_x: x,
            group_count_y: y,
            group_count_z: z,
        });
    }

    /// Declare a resource resident for the command buffer
    /// (`useResource:usage:`).
    pub fn use_resource(&mut self, resource: ArgumentResourceRef, usage: MTLResourceUsage) {
        self.buffer.use_resource(resource, usage);
    }

    /// Declare every allocation in a heap resident
    /// (`useHeap:`).
    pub fn use_heap(&mut self, heap: &MTLHeap, usage: MTLResourceUsage) {
        use_heap_resources(self.buffer, heap, usage);
    }

    /// Coherence queries, forwarded to the command buffer.
    /// While this encoder is open they answer conservatively.
    pub fn reads_unbound(&self) -> bool {
        self.buffer.reads_unbound()
    }

    pub fn writes_unbound(&self) -> bool {
        self.buffer.writes_unbound()
    }

    pub fn wrote_block(&self, id: super::coherence::SharedBlockId) -> bool {
        self.buffer.wrote_block(id)
    }

    pub fn declare_read_block(&mut self, id: super::coherence::SharedBlockId) {
        self.buffer.declare_read_block(id);
    }

    /// End encoding and close the encoder for coherence
    /// purposes.
    pub fn end_encoding(&mut self) {
        if !self.ended {
            self.ended = true;
            self.buffer.note_encoder_closed();
        }
    }

    pub fn is_ended(&self) -> bool {
        self.ended
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::MTLDevice;
    use coregraphics::CGColor;

    const TRIANGLE_MSL: &str = r#"
        vertex float4 vertex_main(float2 position [[position]], constant float2 *scale [[buffer(0)]]) {
            return float4(position.x * scale.x, position.y * scale.y, 0.0, 1.0);
        }
        fragment float4 fragment_main(float4 in [[stage_in]], constant float4 *color [[buffer(0)]], constant float4 *color2 [[buffer(1)]]) {
            return color;
        }
    "#;

    fn device_and_buffer() -> (MTLCommandBuffer, MTLBuffer, MTLBuffer) {
        let device = MTLDevice::default_device();
        let mut queue = device.new_command_queue();
        let cmd = queue.make_command_buffer();
        let src = device.new_buffer(1, 64).unwrap();
        let dst = device.new_buffer(2, 64).unwrap();
        (cmd, src, dst)
    }

    #[test]
    fn blit_copies_bytes_and_records() {
        let (mut cmd, mut src, mut dst) = device_and_buffer();
        let payload: Vec<u8> = (0..21).map(|i| i as u8).collect();
        src.write(0, &payload).unwrap();
        {
            let mut enc = cmd.blit_command_encoder();
            enc.copy_buffer_to_buffer(&src, 0, &mut dst, 0, 21).unwrap();
            enc.end_encoding();
            assert!(enc.is_ended());
        }
        assert_eq!(&dst.contents()[..21], &payload[..]);
        assert!(cmd.commands().contains(&VulkanCommand::CopyBuffer {
            src_buffer: 1,
            dst_buffer: 2,
            size: 21,
        }));
    }

    #[test]
    fn blit_fill_and_bounds() {
        let (mut cmd, src, mut dst) = device_and_buffer();
        {
            let mut enc = cmd.blit_command_encoder();
            enc.fill_buffer(&mut dst, 0, 21, 0xAB).unwrap();
            // 60 + 21 overruns the 64-byte source.
            assert!(enc
                .copy_buffer_to_buffer(&src, 60, &mut dst, 0, 21)
                .is_err());
            enc.end_encoding();
        }
        assert_eq!(&dst.contents()[..21], &[0xAB; 21]);
        assert!(cmd.commands().contains(&VulkanCommand::FillBuffer {
            buffer_id: 2,
            value: 0xAB,
            length: 21,
        }));
    }

    #[test]
    fn blit_texture_copies_move_pixels() {
        let device = MTLDevice::default_device();
        let mut queue = device.new_command_queue();
        let mut cmd = queue.make_command_buffer();
        let mut src = device.new_buffer(1, 16).unwrap();
        let mut tex = device.new_texture(2, 2, 2, "bgra8Unorm").unwrap();
        let mut tex2 = device.new_texture(3, 2, 2, "bgra8Unorm").unwrap();
        let red = CGColor::red().to_rgba_u8();
        let mut bytes = Vec::new();
        for _ in 0..4 {
            bytes.extend_from_slice(&red);
        }
        src.write(0, &bytes).unwrap();
        {
            let mut enc = cmd.blit_command_encoder();
            enc.copy_buffer_to_texture(&src, &mut tex).unwrap();
            enc.copy_texture_to_texture(&tex, &mut tex2).unwrap();
            enc.end_encoding();
        }
        assert_eq!(tex.pixel(0, 0), Some([255, 0, 0, 255]));
        assert_eq!(tex2.pixel(1, 1), Some([255, 0, 0, 255]));
        assert!(cmd.commands().contains(&VulkanCommand::CopyBufferToImage {
            buffer_id: 1,
            image_id: 2,
        }));
        assert!(cmd.commands().contains(&VulkanCommand::CopyTexture {
            src_texture: 2,
            dst_texture: 3,
        }));
    }

    #[test]
    fn render_encoder_records_pass() {
        let device = MTLDevice::default_device();
        let mut queue = device.new_command_queue();
        let mut cmd = queue.make_command_buffer();
        let pipeline =
            MTLRenderPipelineState::new(7, "triangle", "vertex_main", "fragment_main");
        let buffer = device.new_buffer(1, 36).unwrap();
        let descriptor = MTLRenderPassDescriptor::new([0.0, 0.0, 1.0, 1.0]);
        {
            let mut enc = cmd.render_command_encoder(&descriptor);
            enc.set_render_pipeline_state(&pipeline);
            enc.set_viewport(0.0, 0.0, 200.0, 200.0);
            enc.set_scissor_rect(0.0, 0.0, 100.0, 100.0);
            enc.set_vertex_buffer(&buffer);
            enc.draw_primitives(3);
            enc.draw_indexed_primitives(6, 0);
            enc.end_encoding();
            assert!(enc.is_ended());
        }
        let cmds = cmd.commands();
        assert_eq!(
            cmds[0],
            VulkanCommand::BeginRenderPass {
                clear_color: [0.0, 0.0, 1.0, 1.0]
            }
        );
        assert!(cmds.contains(&VulkanCommand::SetViewport {
            x: 0.0,
            y: 0.0,
            width: 200.0,
            height: 200.0,
        }));
        assert!(cmds.contains(&VulkanCommand::SetScissor {
            x: 0.0,
            y: 0.0,
            width: 100.0,
            height: 100.0,
        }));
        assert!(cmds.contains(&VulkanCommand::Draw {
            vertex_count: 3,
            first_vertex: 0,
        }));
        assert!(cmds.contains(&VulkanCommand::DrawIndexed {
            index_count: 6,
            first_index: 0,
        }));
        assert_eq!(cmds[cmds.len() - 1], VulkanCommand::EndRenderPass);
    }

    #[test]
    fn feature_sets_are_listed() {
        let device = MTLDevice::default_device();
        assert!(device.supports_feature_set("iOS_GPUFamily1_v4"));
        assert!(device.supports_feature_set("iOS_GPUFamily5_v1"));
        assert!(!device.supports_feature_set("iOS_GPUFamily9_v1"));
        assert_eq!(device.feature_sets().len(), 8);
        assert!(device.supports_family(1));
        assert!(!device.supports_family(2));
    }

    #[test]
    fn library_compiles_msl_to_spirv() {
        let lib = MTLLibrary::new(TRIANGLE_MSL).unwrap();
        assert_eq!(
            lib.function_names(),
            vec!["vertex_main".to_string(), "fragment_main".to_string()]
        );
        let vertex = lib.make_function("vertex_main").unwrap();
        assert_eq!(vertex.stage, Stage::Vertex);
        assert!(!vertex.spirv.is_empty());
        assert_eq!(vertex.spirv[0], 0x07230203);
        let fragment = lib.make_function("fragment_main").unwrap();
        assert_eq!(fragment.stage, Stage::Fragment);
        assert!(lib.make_function("missing").is_none());
        assert!(!lib.vertex_spirv().is_empty());
        assert!(!lib.fragment_spirv().is_empty());
    }

    #[test]
    fn library_rejects_bad_msl() {
        assert!(MTLLibrary::new("not a shader").is_err());
        assert!(MTLLibrary::new("vertex float4 only_vertex(float2 p [[position]]) { return float4(p, 0.0, 1.0); }").is_err());
    }
}
