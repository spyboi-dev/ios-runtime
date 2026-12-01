//! Real Vulkan rendering on the host software device (lavapipe).
//! x86_64 only: the qemu-aarch64 test target has no Vulkan loader.
//! The device renders the same triangle the CPU rasterizer draws,
//! into an offscreen image that is copied to a host-visible buffer
//! and read back as RGBA8 pixels. This is software rendering on a
//! CPU Vulkan driver, not GPU rendering.

use ash::vk;
use std::ffi::CString;
use std::fmt;

const VERT_SPV: &[u8] = include_bytes!("../shaders/triangle.vert.spv");
const FRAG_SPV: &[u8] = include_bytes!("../shaders/triangle.frag.spv");

#[derive(Debug)]
pub enum VulkanError {
    LoadFailed(String),
    NoDevice,
    NoGraphicsQueue,
    NoMemoryType,
    Vulkan(vk::Result),
}

impl fmt::Display for VulkanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::LoadFailed(e) => write!(f, "failed to load Vulkan loader: {e}"),
            Self::NoDevice => write!(f, "no Vulkan physical device found"),
            Self::NoGraphicsQueue => write!(f, "no graphics queue family found"),
            Self::NoMemoryType => write!(f, "no suitable Vulkan memory type found"),
            Self::Vulkan(r) => write!(f, "Vulkan error: {r:?}"),
        }
    }
}

impl std::error::Error for VulkanError {}

impl From<vk::Result> for VulkanError {
    fn from(r: vk::Result) -> Self {
        Self::Vulkan(r)
    }
}

fn spv_words(bytes: &[u8]) -> Vec<u32> {
    bytes
        .chunks_exact(4)
        .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect()
}

fn find_memory_type(
    props: &vk::PhysicalDeviceMemoryProperties,
    type_bits: u32,
    flags: vk::MemoryPropertyFlags,
) -> Option<u32> {
    for i in 0..props.memory_type_count {
        if type_bits & (1 << i) != 0
            && props.memory_types[i as usize]
                .property_flags
                .contains(flags)
        {
            return Some(i);
        }
    }
    None
}

/// A Vulkan device backed by the host software driver. Picks a CPU
/// device (llvmpipe) when one enumerates, otherwise the first device.
pub struct VulkanSoftwareDevice {
    #[allow(dead_code)]
    entry: ash::Entry,
    instance: ash::Instance,
    physical: vk::PhysicalDevice,
    device: ash::Device,
    queue_family: u32,
    queue: vk::Queue,
    device_name: String,
}

impl VulkanSoftwareDevice {
    pub fn new() -> Result<Self, VulkanError> {
        let entry = unsafe { ash::Entry::load() }
            .map_err(|e| VulkanError::LoadFailed(e.to_string()))?;
        let app_name = CString::new("ios-runtime").unwrap();
        let app_info = vk::ApplicationInfo::default()
            .application_name(&app_name)
            .api_version(vk::make_api_version(0, 1, 0, 0));
        let create_info = vk::InstanceCreateInfo::default().application_info(&app_info);
        let instance = unsafe { entry.create_instance(&create_info, None) }?;
        let physicals = unsafe { instance.enumerate_physical_devices() }?;
        let physical = physicals
            .iter()
            .copied()
            .find(|&p| {
                let props = unsafe { instance.get_physical_device_properties(p) };
                props.device_type == vk::PhysicalDeviceType::CPU
            })
            .or_else(|| physicals.first().copied())
            .ok_or(VulkanError::NoDevice)?;
        let props = unsafe { instance.get_physical_device_properties(physical) };
        let device_name = props
            .device_name_as_c_str()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let families =
            unsafe { instance.get_physical_device_queue_family_properties(physical) };
        let queue_family = families
            .iter()
            .position(|f| f.queue_flags.contains(vk::QueueFlags::GRAPHICS))
            .ok_or(VulkanError::NoGraphicsQueue)? as u32;
        let priorities = [1.0f32];
        let queue_info = vk::DeviceQueueCreateInfo::default()
            .queue_family_index(queue_family)
            .queue_priorities(&priorities);
        let device_info = vk::DeviceCreateInfo::default().queue_create_infos(std::slice::from_ref(
            &queue_info,
        ));
        let device = unsafe { instance.create_device(physical, &device_info, None) }?;
        let queue = unsafe { device.get_device_queue(queue_family, 0) };
        Ok(Self {
            entry,
            instance,
            physical,
            device,
            queue_family,
            queue,
            device_name,
        })
    }

    pub fn device_name(&self) -> &str {
        &self.device_name
    }

    /// Render a triangle over a clear color with the built-in
    /// shaders and return the framebuffer as RGBA8 bytes,
    /// row-major from the top.
    pub fn render_triangle(
        &self,
        width: u32,
        height: u32,
        clear_color: [f32; 4],
        vertices: &[[f32; 2]; 3],
    ) -> Result<Vec<u8>, VulkanError> {
        self.render_with_spirv(
            width,
            height,
            clear_color,
            vertices,
            &spv_words(VERT_SPV),
            &spv_words(FRAG_SPV),
            &[],
        )
    }

    /// Render a triangle with caller-supplied SPIR-V modules and
    /// push-constant bytes. The modules must be real SPIR-V: they
    /// are loaded into shader modules here, so a bad module fails
    /// at pipeline creation. Push constants, when present, are
    /// laid out at offset 0 for both stages and must be a multiple
    /// of 4 bytes.
    pub fn render_with_spirv(
        &self,
        width: u32,
        height: u32,
        clear_color: [f32; 4],
        vertices: &[[f32; 2]; 3],
        vert_spv: &[u32],
        frag_spv: &[u32],
        push_constants: &[u8],
    ) -> Result<Vec<u8>, VulkanError> {
        if !push_constants.is_empty() && push_constants.len() % 4 != 0 {
            return Err(VulkanError::LoadFailed(
                "push constants must be a multiple of 4 bytes".to_string(),
            ));
        }
        let device = &self.device;
        let format = vk::Format::R8G8B8A8_UNORM;
        let extent = vk::Extent3D {
            width,
            height,
            depth: 1,
        };

        let mem_props = unsafe {
            self.instance
                .get_physical_device_memory_properties(self.physical)
        };
        let image_info = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(format)
            .extent(extent)
            .mip_levels(1)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::OPTIMAL)
            .usage(vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_SRC)
            .sharing_mode(vk::SharingMode::EXCLUSIVE)
            .initial_layout(vk::ImageLayout::UNDEFINED);
        let image = unsafe { device.create_image(&image_info, None) }?;
        let image_mem_req = unsafe { device.get_image_memory_requirements(image) };
        let image_mem_type = find_memory_type(
            &mem_props,
            image_mem_req.memory_type_bits,
            vk::MemoryPropertyFlags::DEVICE_LOCAL,
        )
        .ok_or(VulkanError::NoMemoryType)?;
        let image_alloc = vk::MemoryAllocateInfo::default()
            .allocation_size(image_mem_req.size)
            .memory_type_index(image_mem_type);
        let image_mem = unsafe { device.allocate_memory(&image_alloc, None) }?;
        unsafe { device.bind_image_memory(image, image_mem, 0) }?;

        let view_info = vk::ImageViewCreateInfo::default()
            .image(image)
            .view_type(vk::ImageViewType::TYPE_2D)
            .format(format)
            .subresource_range(
                vk::ImageSubresourceRange::default()
                    .aspect_mask(vk::ImageAspectFlags::COLOR)
                    .level_count(1)
                    .layer_count(1),
            );
        let image_view = unsafe { device.create_image_view(&view_info, None) }?;

        let clear_value = vk::ClearValue {
            color: vk::ClearColorValue {
                float32: clear_color,
            },
        };
        let attachment = vk::AttachmentDescription::default()
            .format(format)
            .samples(vk::SampleCountFlags::TYPE_1)
            .load_op(vk::AttachmentLoadOp::CLEAR)
            .store_op(vk::AttachmentStoreOp::STORE)
            .initial_layout(vk::ImageLayout::UNDEFINED)
            .final_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL);
        let color_ref = vk::AttachmentReference::default()
            .attachment(0)
            .layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL);
        let subpass = vk::SubpassDescription::default()
            .pipeline_bind_point(vk::PipelineBindPoint::GRAPHICS)
            .color_attachments(std::slice::from_ref(&color_ref));
        let render_pass_info = vk::RenderPassCreateInfo::default()
            .attachments(std::slice::from_ref(&attachment))
            .subpasses(std::slice::from_ref(&subpass));
        let render_pass = unsafe { device.create_render_pass(&render_pass_info, None) }?;
        let fb_info = vk::FramebufferCreateInfo::default()
            .render_pass(render_pass)
            .attachments(std::slice::from_ref(&image_view))
            .width(width)
            .height(height)
            .layers(1);
        let framebuffer = unsafe { device.create_framebuffer(&fb_info, None) }?;

        let vert_module = unsafe {
            device.create_shader_module(
                &vk::ShaderModuleCreateInfo::default().code(vert_spv),
                None,
            )
        }?;
        let frag_module = unsafe {
            device.create_shader_module(
                &vk::ShaderModuleCreateInfo::default().code(frag_spv),
                None,
            )
        }?;
        let entry_name = CString::new("main").unwrap();
        let stages = [
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::VERTEX)
                .module(vert_module)
                .name(&entry_name),
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::FRAGMENT)
                .module(frag_module)
                .name(&entry_name),
        ];
        let binding = vk::VertexInputBindingDescription::default()
            .binding(0)
            .stride(8)
            .input_rate(vk::VertexInputRate::VERTEX);
        let attribute = vk::VertexInputAttributeDescription::default()
            .location(0)
            .binding(0)
            .format(vk::Format::R32G32_SFLOAT)
            .offset(0);
        let vertex_input = vk::PipelineVertexInputStateCreateInfo::default()
            .vertex_binding_descriptions(std::slice::from_ref(&binding))
            .vertex_attribute_descriptions(std::slice::from_ref(&attribute));
        let input_assembly = vk::PipelineInputAssemblyStateCreateInfo::default()
            .topology(vk::PrimitiveTopology::TRIANGLE_LIST);
        let viewport = vk::Viewport::default()
            .width(width as f32)
            .height(height as f32)
            .max_depth(1.0);
        let scissor = vk::Rect2D::default().extent(vk::Extent2D { width, height });
        let viewport_state = vk::PipelineViewportStateCreateInfo::default()
            .viewports(std::slice::from_ref(&viewport))
            .scissors(std::slice::from_ref(&scissor));
        let raster = vk::PipelineRasterizationStateCreateInfo::default()
            .polygon_mode(vk::PolygonMode::FILL)
            .cull_mode(vk::CullModeFlags::NONE)
            .front_face(vk::FrontFace::COUNTER_CLOCKWISE)
            .line_width(1.0);
        let multisample = vk::PipelineMultisampleStateCreateInfo::default()
            .rasterization_samples(vk::SampleCountFlags::TYPE_1);
        let blend_attachment = vk::PipelineColorBlendAttachmentState::default()
            .color_write_mask(vk::ColorComponentFlags::RGBA);
        let blend = vk::PipelineColorBlendStateCreateInfo::default()
            .attachments(std::slice::from_ref(&blend_attachment));
        let push_range = vk::PushConstantRange::default()
            .stage_flags(vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT)
            .offset(0)
            .size(push_constants.len() as u32);
        let mut layout_info = vk::PipelineLayoutCreateInfo::default();
        if !push_constants.is_empty() {
            layout_info = layout_info.push_constant_ranges(std::slice::from_ref(&push_range));
        }
        let pipeline_layout = unsafe { device.create_pipeline_layout(&layout_info, None) }?;
        let pipeline_info = vk::GraphicsPipelineCreateInfo::default()
            .stages(&stages)
            .vertex_input_state(&vertex_input)
            .input_assembly_state(&input_assembly)
            .viewport_state(&viewport_state)
            .rasterization_state(&raster)
            .multisample_state(&multisample)
            .color_blend_state(&blend)
            .layout(pipeline_layout)
            .render_pass(render_pass)
            .subpass(0);
        let pipelines = unsafe {
            device.create_graphics_pipelines(
                vk::PipelineCache::null(),
                std::slice::from_ref(&pipeline_info),
                None,
            )
        };
        let pipeline = match pipelines {
            Ok(p) => p.into_iter().next().unwrap(),
            Err((_, e)) => return Err(VulkanError::Vulkan(e)),
        };

        let vertex_bytes: [u8; 24] = {
            let mut b = [0u8; 24];
            for (i, v) in vertices.iter().enumerate() {
                b[i * 8..i * 8 + 4].copy_from_slice(&v[0].to_le_bytes());
                b[i * 8 + 4..i * 8 + 8].copy_from_slice(&v[1].to_le_bytes());
            }
            b
        };
        let buffer_info = vk::BufferCreateInfo::default()
            .size(vertex_bytes.len() as u64)
            .usage(vk::BufferUsageFlags::VERTEX_BUFFER)
            .sharing_mode(vk::SharingMode::EXCLUSIVE);
        let vertex_buffer = unsafe { device.create_buffer(&buffer_info, None) }?;
        let vb_req = unsafe { device.get_buffer_memory_requirements(vertex_buffer) };
        let vb_mem_type = find_memory_type(
            &mem_props,
            vb_req.memory_type_bits,
            vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
        )
        .ok_or(VulkanError::NoMemoryType)?;
        let vb_alloc = vk::MemoryAllocateInfo::default()
            .allocation_size(vb_req.size)
            .memory_type_index(vb_mem_type);
        let vb_mem = unsafe { device.allocate_memory(&vb_alloc, None) }?;
        unsafe { device.bind_buffer_memory(vertex_buffer, vb_mem, 0) }?;
        unsafe {
            let ptr = device.map_memory(vb_mem, 0, vb_req.size, vk::MemoryMapFlags::empty())?
                as *mut u8;
            std::ptr::copy_nonoverlapping(vertex_bytes.as_ptr(), ptr, vertex_bytes.len());
            device.unmap_memory(vb_mem);
        }

        let staging_size = (width as u64) * (height as u64) * 4;
        let staging_info = vk::BufferCreateInfo::default()
            .size(staging_size)
            .usage(vk::BufferUsageFlags::TRANSFER_DST)
            .sharing_mode(vk::SharingMode::EXCLUSIVE);
        let staging_buffer = unsafe { device.create_buffer(&staging_info, None) }?;
        let st_req = unsafe { device.get_buffer_memory_requirements(staging_buffer) };
        let st_mem_type = find_memory_type(
            &mem_props,
            st_req.memory_type_bits,
            vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
        )
        .ok_or(VulkanError::NoMemoryType)?;
        let st_alloc = vk::MemoryAllocateInfo::default()
            .allocation_size(st_req.size)
            .memory_type_index(st_mem_type);
        let staging_mem = unsafe { device.allocate_memory(&st_alloc, None) }?;
        unsafe { device.bind_buffer_memory(staging_buffer, staging_mem, 0) }?;

        let pool_info = vk::CommandPoolCreateInfo::default()
            .queue_family_index(self.queue_family)
            .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER);
        let pool = unsafe { device.create_command_pool(&pool_info, None) }?;
        let cmd_alloc = vk::CommandBufferAllocateInfo::default()
            .command_pool(pool)
            .level(vk::CommandBufferLevel::PRIMARY)
            .command_buffer_count(1);
        let cmd = unsafe { device.allocate_command_buffers(&cmd_alloc) }?[0];
        let begin_info = vk::CommandBufferBeginInfo::default();
        unsafe { device.begin_command_buffer(cmd, &begin_info) }?;
        let pass_info = vk::RenderPassBeginInfo::default()
            .render_pass(render_pass)
            .framebuffer(framebuffer)
            .render_area(vk::Rect2D::default().extent(vk::Extent2D { width, height }))
            .clear_values(std::slice::from_ref(&clear_value));
        unsafe {
            device.cmd_begin_render_pass(cmd, &pass_info, vk::SubpassContents::INLINE);
            device.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, pipeline);
            if !push_constants.is_empty() {
                device.cmd_push_constants(
                    cmd,
                    pipeline_layout,
                    vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT,
                    0,
                    push_constants,
                );
            }
            device.cmd_bind_vertex_buffers(cmd, 0, &[vertex_buffer], &[0]);
            device.cmd_draw(cmd, 3, 1, 0, 0);
            device.cmd_end_render_pass(cmd);
            let region = vk::BufferImageCopy::default()
                .image_subresource(
                    vk::ImageSubresourceLayers::default()
                        .aspect_mask(vk::ImageAspectFlags::COLOR)
                        .layer_count(1),
                )
                .image_extent(extent);
            device.cmd_copy_image_to_buffer(
                cmd,
                image,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                staging_buffer,
                std::slice::from_ref(&region),
            );
            device.end_command_buffer(cmd)?;
        }
        let fence_info = vk::FenceCreateInfo::default();
        let fence = unsafe { device.create_fence(&fence_info, None) }?;
        let submit = vk::SubmitInfo::default().command_buffers(std::slice::from_ref(&cmd));
        unsafe {
            device.queue_submit(self.queue, std::slice::from_ref(&submit), fence)?;
            device.wait_for_fences(std::slice::from_ref(&fence), true, u64::MAX)?;
        }
        let pixels = unsafe {
            let ptr = device.map_memory(
                staging_mem,
                0,
                staging_size,
                vk::MemoryMapFlags::empty(),
            )? as *const u8;
            let mut out = vec![0u8; staging_size as usize];
            std::ptr::copy_nonoverlapping(ptr, out.as_mut_ptr(), staging_size as usize);
            device.unmap_memory(staging_mem);
            out
        };

        unsafe {
            device.destroy_fence(fence, None);
            device.free_command_buffers(pool, &[cmd]);
            device.destroy_command_pool(pool, None);
            device.destroy_buffer(staging_buffer, None);
            device.free_memory(staging_mem, None);
            device.destroy_buffer(vertex_buffer, None);
            device.free_memory(vb_mem, None);
            device.destroy_pipeline(pipeline, None);
            device.destroy_pipeline_layout(pipeline_layout, None);
            device.destroy_shader_module(vert_module, None);
            device.destroy_shader_module(frag_module, None);
            device.destroy_framebuffer(framebuffer, None);
            device.destroy_render_pass(render_pass, None);
            device.destroy_image_view(image_view, None);
            device.destroy_image(image, None);
            device.free_memory(image_mem, None);
        }
        Ok(pixels)
    }
}

impl VulkanSoftwareDevice {
    /// Dispatch a SPIR-V compute module on lavapipe and return
    /// the output buffer as floats. `inputs` are the read-only
    /// buffers in binding order; the output is one more buffer
    /// at the next binding, with `output_len` elements. Every
    /// input must hold exactly `output_len` floats.
    ///
    /// The buffers are padded up to a multiple of the kernel
    /// workgroup size (64), so threads past the count write
    /// into padding instead of out of bounds. The output buffer
    /// is host-visible and coherent, so the values are readable
    /// once the queue fence signals. lavapipe is a CPU Vulkan
    /// driver: this is a real compute pipeline on software.
    pub fn dispatch_compute(
        &self,
        compute_spv: &[u32],
        inputs: &[&[f32]],
        output_len: usize,
    ) -> Result<Vec<f32>, VulkanError> {
        self.dispatch_compute_inner(compute_spv, inputs, output_len, &[])
    }

    /// Dispatch a compute module with function constants
    /// applied as SPIR-V specialization constants: `constants`
    /// is (spec id, value) pairs, and the value overrides the
    /// module default for that spec id at pipeline creation.
    pub fn dispatch_compute_with_constants(
        &self,
        compute_spv: &[u32],
        inputs: &[&[f32]],
        output_len: usize,
        constants: &[(u32, f32)],
    ) -> Result<Vec<f32>, VulkanError> {
        self.dispatch_compute_inner(compute_spv, inputs, output_len, constants)
    }

    fn dispatch_compute_inner(
        &self,
        compute_spv: &[u32],
        inputs: &[&[f32]],
        output_len: usize,
        constants: &[(u32, f32)],
    ) -> Result<Vec<f32>, VulkanError> {
        use crate::compute::COMPUTE_LOCAL_SIZE;
        if output_len == 0 {
            return Err(VulkanError::LoadFailed(
                "compute dispatch needs at least one output element".to_string(),
            ));
        }
        for input in inputs {
            if input.len() != output_len {
                return Err(VulkanError::LoadFailed(format!(
                    "compute input has {} elements, expected {output_len}",
                    input.len()
                )));
            }
        }
        let device = &self.device;
        let local = COMPUTE_LOCAL_SIZE as usize;
        let padded = output_len.div_ceil(local) * local;
        let groups = (padded / local) as u32;
        let buffer_count = inputs.len() + 1;
        let mem_props = unsafe {
            self.instance
                .get_physical_device_memory_properties(self.physical)
        };

        // One host-visible storage buffer per binding, padded.
        let mut buffers = Vec::new();
        let mut memories = Vec::new();
        for _ in 0..buffer_count {
            let size = (padded * 4) as u64;
            let buffer_info = vk::BufferCreateInfo::default()
                .size(size)
                .usage(vk::BufferUsageFlags::STORAGE_BUFFER)
                .sharing_mode(vk::SharingMode::EXCLUSIVE);
            let buffer = unsafe { device.create_buffer(&buffer_info, None) }?;
            let req = unsafe { device.get_buffer_memory_requirements(buffer) };
            let mem_type = find_memory_type(
                &mem_props,
                req.memory_type_bits,
                vk::MemoryPropertyFlags::HOST_VISIBLE
                    | vk::MemoryPropertyFlags::HOST_COHERENT,
            )
            .ok_or(VulkanError::NoMemoryType)?;
            let alloc = vk::MemoryAllocateInfo::default()
                .allocation_size(req.size)
                .memory_type_index(mem_type);
            let memory = unsafe { device.allocate_memory(&alloc, None) }?;
            unsafe { device.bind_buffer_memory(buffer, memory, 0) }?;
            buffers.push(buffer);
            memories.push(memory);
        }
        // Fill the input buffers; the output buffer starts zeroed.
        for (slot, input) in inputs.iter().enumerate() {
            let bytes: Vec<u8> = input
                .iter()
                .flat_map(|v| v.to_le_bytes())
                .chain(std::iter::repeat(0u8).take((padded - input.len()) * 4))
                .collect();
            unsafe {
                let ptr = device.map_memory(
                    memories[slot],
                    0,
                    bytes.len() as u64,
                    vk::MemoryMapFlags::empty(),
                )? as *mut u8;
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
                device.unmap_memory(memories[slot]);
            }
        }

        let bindings: Vec<vk::DescriptorSetLayoutBinding> = (0..buffer_count)
            .map(|i| {
                vk::DescriptorSetLayoutBinding::default()
                    .binding(i as u32)
                    .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                    .descriptor_count(1)
                    .stage_flags(vk::ShaderStageFlags::COMPUTE)
            })
            .collect();
        let layout_info =
            vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings);
        let set_layout = unsafe { device.create_descriptor_set_layout(&layout_info, None) }?;
        let pool_size = vk::DescriptorPoolSize::default()
            .ty(vk::DescriptorType::STORAGE_BUFFER)
            .descriptor_count(buffer_count as u32);
        let pool_info = vk::DescriptorPoolCreateInfo::default()
            .max_sets(1)
            .pool_sizes(std::slice::from_ref(&pool_size));
        let pool = unsafe { device.create_descriptor_pool(&pool_info, None) }?;
        let alloc_info = vk::DescriptorSetAllocateInfo::default()
            .descriptor_pool(pool)
            .set_layouts(std::slice::from_ref(&set_layout));
        let set = unsafe { device.allocate_descriptor_sets(&alloc_info) }?[0];
        let buffer_infos: Vec<vk::DescriptorBufferInfo> = buffers
            .iter()
            .map(|b| {
                vk::DescriptorBufferInfo::default()
                    .buffer(*b)
                    .offset(0)
                    .range((padded * 4) as u64)
            })
            .collect();
        let writes: Vec<vk::WriteDescriptorSet> = buffer_infos
            .iter()
            .enumerate()
            .map(|(i, info)| {
                vk::WriteDescriptorSet::default()
                    .dst_set(set)
                    .dst_binding(i as u32)
                    .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                    .buffer_info(std::slice::from_ref(info))
            })
            .collect();
        unsafe { device.update_descriptor_sets(&writes, &[]) };

        let module = unsafe {
            device.create_shader_module(
                &vk::ShaderModuleCreateInfo::default().code(compute_spv),
                None,
            )
        }?;
        let entry_name = CString::new("main").unwrap();
        let mut spec_data = Vec::new();
        let mut spec_entries = Vec::new();
        for (i, (id, value)) in constants.iter().enumerate() {
            spec_entries.push(
                vk::SpecializationMapEntry::default()
                    .constant_id(*id)
                    .offset((i * 4) as u32)
                    .size(4),
            );
            spec_data.extend_from_slice(&value.to_le_bytes());
        }
        let spec_info = vk::SpecializationInfo::default()
            .map_entries(&spec_entries)
            .data(&spec_data);
        let stage = vk::PipelineShaderStageCreateInfo::default()
            .stage(vk::ShaderStageFlags::COMPUTE)
            .module(module)
            .name(&entry_name)
            .specialization_info(&spec_info);
        let pipeline_layout_info =
            vk::PipelineLayoutCreateInfo::default().set_layouts(std::slice::from_ref(&set_layout));
        let pipeline_layout =
            unsafe { device.create_pipeline_layout(&pipeline_layout_info, None) }?;
        let pipeline_info = vk::ComputePipelineCreateInfo::default()
            .stage(stage)
            .layout(pipeline_layout);
        let pipelines = unsafe {
            device.create_compute_pipelines(
                vk::PipelineCache::null(),
                std::slice::from_ref(&pipeline_info),
                None,
            )
        };
        let pipeline = match pipelines {
            Ok(p) => p.into_iter().next().unwrap(),
            Err((_, e)) => return Err(VulkanError::Vulkan(e)),
        };

        let pool_info = vk::CommandPoolCreateInfo::default()
            .queue_family_index(self.queue_family)
            .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER);
        let cmd_pool = unsafe { device.create_command_pool(&pool_info, None) }?;
        let cmd_alloc = vk::CommandBufferAllocateInfo::default()
            .command_pool(cmd_pool)
            .level(vk::CommandBufferLevel::PRIMARY)
            .command_buffer_count(1);
        let cmd = unsafe { device.allocate_command_buffers(&cmd_alloc) }?[0];
        let begin_info = vk::CommandBufferBeginInfo::default();
        unsafe {
            device.begin_command_buffer(cmd, &begin_info)?;
            device.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::COMPUTE, pipeline);
            device.cmd_bind_descriptor_sets(
                cmd,
                vk::PipelineBindPoint::COMPUTE,
                pipeline_layout,
                0,
                &[set],
                &[],
            );
            device.cmd_dispatch(cmd, groups, 1, 1);
            device.end_command_buffer(cmd)?;
        }
        let fence = unsafe { device.create_fence(&vk::FenceCreateInfo::default(), None) }?;
        let submit = vk::SubmitInfo::default().command_buffers(std::slice::from_ref(&cmd));
        unsafe {
            device.queue_submit(self.queue, std::slice::from_ref(&submit), fence)?;
            device.wait_for_fences(std::slice::from_ref(&fence), true, u64::MAX)?;
        }
        let out_index = inputs.len();
        let out_bytes = (output_len * 4) as u64;
        let out = unsafe {
            let ptr = device.map_memory(
                memories[out_index],
                0,
                out_bytes,
                vk::MemoryMapFlags::empty(),
            )? as *const u8;
            let mut bytes = vec![0u8; output_len * 4];
            std::ptr::copy_nonoverlapping(ptr, bytes.as_mut_ptr(), output_len * 4);
            device.unmap_memory(memories[out_index]);
            bytes
                .chunks_exact(4)
                .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                .collect()
        };

        unsafe {
            device.destroy_fence(fence, None);
            device.free_command_buffers(cmd_pool, &[cmd]);
            device.destroy_command_pool(cmd_pool, None);
            device.destroy_pipeline(pipeline, None);
            device.destroy_pipeline_layout(pipeline_layout, None);
            device.destroy_shader_module(module, None);
            device.destroy_descriptor_pool(pool, None);
            device.destroy_descriptor_set_layout(set_layout, None);
            for (buffer, memory) in buffers.iter().zip(memories.iter()) {
                device.destroy_buffer(*buffer, None);
                device.free_memory(*memory, None);
            }
        }
        Ok(out)
    }
}

impl Drop for VulkanSoftwareDevice {
    fn drop(&mut self) {
        unsafe {
            self.device.device_wait_idle().ok();
            self.device.destroy_device(None);
            self.instance.destroy_instance(None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rasterizer::{render_metal_triangle, test_triangle};

    fn pixel(pixels: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
        let off = ((y * width + x) * 4) as usize;
        [
            pixels[off],
            pixels[off + 1],
            pixels[off + 2],
            pixels[off + 3],
        ]
    }

    #[test]
    fn lavapipe_enumerates_and_renders_triangle() {
        let dev = VulkanSoftwareDevice::new().expect("lavapipe device enumerates");
        assert!(
            dev.device_name().contains("llvmpipe") || dev.device_name().contains("lavapipe"),
            "unexpected device: {}",
            dev.device_name()
        );
        let tri = test_triangle();
        let verts = [
            [tri.0[0].x, tri.0[0].y],
            [tri.0[1].x, tri.0[1].y],
            [tri.0[2].x, tri.0[2].y],
        ];
        let pixels = dev
            .render_triangle(64, 64, [0.0, 0.0, 1.0, 1.0], &verts)
            .expect("lavapipe renders");
        assert_eq!(pixels.len(), 64 * 64 * 4);
        assert_eq!(pixel(&pixels, 64, 32, 32), [255, 0, 0, 255]);
        assert_eq!(pixel(&pixels, 64, 0, 0), [0, 0, 255, 255]);
        assert_eq!(pixel(&pixels, 64, 63, 63), [0, 0, 255, 255]);
    }

    #[test]
    fn msl_compiled_to_spirv_renders_on_lavapipe() {
        use crate::msl::{render_msl_triangle, MslProgram};
        use crate::spirv::{compile_msl_to_spirv, push_constant_bytes, validate_spirv};
        let source = r#"
            vertex float4 vmain(float2 position [[position]], constant float2 *scale [[buffer(0)]]) {
                return float4(position.x * scale.x, position.y * scale.y, 0.0, 1.0);
            }
            fragment float4 fmain(float4 in [[stage_in]], constant float4 *color [[buffer(0)]], constant float4 *color2 [[buffer(1)]]) {
                return color;
            }
        "#;
        let program = MslProgram::parse(source).unwrap();
        let compiled = compile_msl_to_spirv(&program).unwrap();
        validate_spirv(&compiled.vertex).unwrap();
        validate_spirv(&compiled.fragment).unwrap();
        let uniforms = crate::Uniforms {
            scale: [2.0, 2.0],
            color: [1.0, 0.0, 0.0, 1.0],
            ..crate::Uniforms::default()
        };
        let dev = VulkanSoftwareDevice::new().expect("lavapipe device enumerates");
        let tri = test_triangle();
        let verts = [
            [tri.0[0].x, tri.0[0].y],
            [tri.0[1].x, tri.0[1].y],
            [tri.0[2].x, tri.0[2].y],
        ];
        let vk_pixels = dev
            .render_with_spirv(
                64,
                64,
                [0.0, 0.0, 1.0, 1.0],
                &verts,
                &compiled.vertex,
                &compiled.fragment,
                &push_constant_bytes(&uniforms),
            )
            .expect("lavapipe renders compiled MSL");
        // The triangle is scaled to the framebuffer edges, so the
        // Vulkan Y flip shows at the corners: the Vulkan top-left
        // corner is a triangle vertex (red) while the CPU
        // rasterizer's top-left is clear (blue). The center agrees
        // and the red counts agree, which is the real comparison.
        assert_eq!(pixel(&vk_pixels, 64, 32, 32), [255, 0, 0, 255]);
        assert_eq!(pixel(&vk_pixels, 64, 0, 63), [0, 0, 255, 255]);
        let cpu = render_msl_triangle(64, 64, &program, &uniforms, [0.0, 0.0, 1.0, 1.0])
            .unwrap();
        assert_eq!(pixel(&vk_pixels, 64, 32, 32), cpu.pixel(32, 32).unwrap());
        assert_eq!(cpu.pixel(0, 0), Some([0, 0, 255, 255]));
        let vk_red = vk_pixels
            .chunks_exact(4)
            .filter(|p| *p == [255, 0, 0, 255])
            .count();
        let cpu_red = cpu
            .pixels()
            .chunks_exact(4)
            .filter(|p| *p == [255, 0, 0, 255])
            .count();
        let diff = vk_red.abs_diff(cpu_red);
        assert!(
            diff * 100 / cpu_red.max(1) < 5,
            "red pixel counts differ too much: vulkan {vk_red}, cpu {cpu_red}"
        );
    }

    #[test]
    fn compute_add_kernel_dispatches_on_lavapipe() {
        use crate::compute::compile_kernel_to_spirv;
        use crate::msl::MslKernel;
        use crate::spirv::validate_spirv;
        let source = r#"
            kernel void add_arrays(device const float *a [[buffer(0)]], device const float *b [[buffer(1)]], device float *out [[buffer(2)]], uint gid [[thread_position_in_grid]]) {
                out[gid] = a[gid] + b[gid];
            }
        "#;
        let kernel = MslKernel::parse(source).unwrap();
        let spv = compile_kernel_to_spirv(&kernel).unwrap();
        validate_spirv(&spv).unwrap();
        let dev = VulkanSoftwareDevice::new().expect("lavapipe device enumerates");
        let a = [1.0f32, 2.0, 3.0, 4.0];
        let b = [10.0f32, 20.0, 30.0, 40.0];
        let out = dev
            .dispatch_compute(&spv, &[&a, &b], 4)
            .expect("lavapipe dispatches the add kernel");
        assert_eq!(out, vec![11.0, 22.0, 33.0, 44.0]);
    }

    #[test]
    fn compute_square_kernel_dispatches_on_lavapipe() {
        use crate::compute::{compile_kernel_to_spirv, run_kernel_cpu};
        use crate::msl::MslKernel;
        use crate::spirv::validate_spirv;
        let source = r#"
            kernel void square(device const float *a [[buffer(0)]], device float *out [[buffer(1)]], uint gid [[thread_position_in_grid]]) {
                out[gid] = a[gid] * a[gid];
            }
        "#;
        let kernel = MslKernel::parse(source).unwrap();
        let spv = compile_kernel_to_spirv(&kernel).unwrap();
        validate_spirv(&spv).unwrap();
        let dev = VulkanSoftwareDevice::new().expect("lavapipe device enumerates");
        let a = [1.0f32, 2.0, 3.0, 4.0, 5.0];
        let out = dev
            .dispatch_compute(&spv, &[&a], 5)
            .expect("lavapipe dispatches the square kernel");
        assert_eq!(out, vec![1.0, 4.0, 9.0, 16.0, 25.0]);
        // The CPU executor agrees, including on a count that is
        // not a multiple of the workgroup size.
        let cpu = run_kernel_cpu(&kernel, &[("a", &a)], 5).unwrap();
        assert_eq!(cpu, out);
    }

    #[test]
    fn compute_scale_kernel_applies_function_constant_on_lavapipe() {
        use crate::advanced::FunctionConstantValues;
        use crate::compute::compile_kernel_to_spirv_with_constants;
        use crate::msl::MslKernel;
        use crate::spirv::validate_spirv;
        let source = r#"
            kernel void scale(device const float *a [[buffer(0)]], device float *out [[buffer(1)]], uint gid [[thread_position_in_grid]]) {
                out[gid] = a[gid] * kScale;
            }
        "#;
        let kernel = MslKernel::parse(source).unwrap();
        let mut constants = FunctionConstantValues::new();
        constants.set_float("kScale", 0, 2.0);
        let spv = compile_kernel_to_spirv_with_constants(&kernel, &constants).unwrap();
        validate_spirv(&spv).unwrap();
        let dev = VulkanSoftwareDevice::new().expect("lavapipe device enumerates");
        let a = [1.0f32, 2.0, 3.0, 4.0];
        // The pipeline applies 3.0, overriding the module's 2.0.
        let out = dev
            .dispatch_compute_with_constants(&spv, &[&a], 4, &[(0, 3.0)])
            .expect("lavapipe dispatches the scale kernel");
        assert_eq!(out, vec![3.0, 6.0, 9.0, 12.0]);
        // With no override the module default applies.
        let out = dev
            .dispatch_compute(&spv, &[&a], 4)
            .expect("lavapipe dispatches with the default constant");
        assert_eq!(out, vec![2.0, 4.0, 6.0, 8.0]);
    }

    #[test]
    fn vulkan_and_cpu_rasterizer_agree_on_triangle() {
        let dev = VulkanSoftwareDevice::new().expect("lavapipe device enumerates");
        let tri = test_triangle();
        let verts = [
            [tri.0[0].x, tri.0[0].y],
            [tri.0[1].x, tri.0[1].y],
            [tri.0[2].x, tri.0[2].y],
        ];
        let vk_pixels = dev
            .render_triangle(64, 64, [0.0, 0.0, 1.0, 1.0], &verts)
            .expect("lavapipe renders");
        let cpu = render_metal_triangle(64, 64, [0.0, 0.0, 1.0, 1.0]).unwrap();
        assert_eq!(pixel(&vk_pixels, 64, 32, 32), cpu.pixel(32, 32).unwrap());
        assert_eq!(pixel(&vk_pixels, 64, 0, 0), cpu.pixel(0, 0).unwrap());
        let vk_red = vk_pixels
            .chunks_exact(4)
            .filter(|p| *p == [255, 0, 0, 255])
            .count();
        let cpu_red = cpu
            .pixels()
            .chunks_exact(4)
            .filter(|p| *p == [255, 0, 0, 255])
            .count();
        let diff = vk_red.abs_diff(cpu_red);
        assert!(
            diff * 100 / cpu_red.max(1) < 5,
            "red pixel counts differ too much: vulkan {vk_red}, cpu {cpu_red}"
        );
    }
}
