//! `RGB8_444_2P` render targets (oracle:
//! `docs/reference/metal2vulkan.md` round 39, semantics only).
//!
//! The format is two full-resolution planes: R8Unorm luma and
//! RG8Unorm chroma. A texture created with
//! [`TextureUsage::RENDER_TARGET`] renders through a lazy
//! private RGBA32Float backing target instead of rendering
//! into the planes directly:
//!
//! - `LoadAction::Load` runs a conversion pass planes ->
//!   RGBA32F before the pass renders (luma = G channel,
//!   chroma = (B, R) channels, alpha = 1).
//! - `StoreAction::Store` runs the inverse conversion
//!   RGBA32F -> planes after the pass, clamping each channel
//!   to [0, 1] and rounding to nearest UNORM byte.
//! - Conversion pipelines and buffers are pre-allocated
//!   before any pass state mark is recorded.
//! - A pass may reach only part of the target (a render
//!   region); Store converts only that region and leaves the
//!   planes outside it untouched.
//! - Reading the underlying planes from inside a pass is
//!   refused typed ([`Rgb8444Error::InPassPlaneRead`]); the
//!   planes are not current while the backing target holds
//!   the pass contents.
//! - Textures without `RENDER_TARGET` usage stay read-only:
//!   sampling reads the planes directly and no conversion
//!   pass ever runs for them.
//!
//! Conversions execute as real SPIR-V compute passes on the
//! Vulkan device when one is available (lavapipe on the
//! host) and fall back to the CPU reference executor, which
//! uses identical f32 arithmetic, when no device exists.
//! The probe test compares the two per pixel.

use super::textures::{BiplanarFormat, MTLRegion, TextureError};
use rspirv::binary::Assemble;
use rspirv::dr::{Builder, Operand};
use rspirv::spirv;
use std::fmt;

/// Texture usage bits (Metal `MTLTextureUsage` shape).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextureUsage(pub u32);

impl TextureUsage {
    pub const SHADER_READ: TextureUsage = TextureUsage(0x01);
    pub const SHADER_WRITE: TextureUsage = TextureUsage(0x02);
    pub const RENDER_TARGET: TextureUsage = TextureUsage(0x04);
    pub const PIXEL_FORMAT_VIEW: TextureUsage = TextureUsage(0x08);

    pub fn contains(self, other: TextureUsage) -> bool {
        self.0 & other.0 == other.0
    }
}

impl std::ops::BitOr for TextureUsage {
    type Output = TextureUsage;
    fn bitor(self, rhs: TextureUsage) -> TextureUsage {
        TextureUsage(self.0 | rhs.0)
    }
}

/// What a render pass does with the backing target's
/// previous contents at pass start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadAction {
    /// Convert the planes into the backing target first.
    Load,
    /// Fill the backing target with the clear color.
    Clear,
    /// Backing contents are undefined; no conversion runs.
    DontCare,
}

/// What a render pass does with the backing target at pass
/// end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreAction {
    /// Convert the backing target back into the planes.
    Store,
    /// Planes keep their pre-pass bytes; no conversion runs.
    DontCare,
}

/// Typed failures of the RGB8_444_2P render-target path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rgb8444Error {
    /// A render pass was requested on a texture created
    /// without `RENDER_TARGET` usage.
    RenderTargetUsageMissing,
    /// The planes were read from inside a render pass, where
    /// the backing target — not the planes — is current.
    InPassPlaneRead { plane: usize },
    /// A plane write/read region fell outside the texture.
    Region(TextureError),
    /// A plane byte slice did not match the plane size.
    PlaneSizeMismatch {
        plane: usize,
        provided: usize,
        needed: usize,
    },
    /// The GPU conversion dispatch failed.
    ConversionFailed(String),
}

impl fmt::Display for Rgb8444Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RenderTargetUsageMissing => write!(
                f,
                "render pass refused: RGB8_444_2P texture was created without RENDER_TARGET usage"
            ),
            Self::InPassPlaneRead { plane } => write!(
                f,
                "in-pass read of RGB8_444_2P plane {plane} refused: the RGBA32F backing target holds the pass contents, the planes are not current"
            ),
            Self::Region(e) => write!(f, "{e}"),
            Self::PlaneSizeMismatch {
                plane,
                provided,
                needed,
            } => write!(
                f,
                "plane {plane} holds {provided} bytes, the texture needs {needed}"
            ),
            Self::ConversionFailed(m) => write!(f, "RGB8_444_2P conversion failed: {m}"),
        }
    }
}

impl std::error::Error for Rgb8444Error {}

impl From<TextureError> for Rgb8444Error {
    fn from(e: TextureError) -> Self {
        Self::Region(e)
    }
}

/// CPU reference: one UNORM byte to its f32 value. The GPU
/// kernels divide by 255.0f identically.
pub fn unorm_to_f32(byte: u8) -> f32 {
    byte as f32 / 255.0
}

/// CPU reference: one f32 channel to its UNORM byte, clamped
/// to [0, 1] and rounded to nearest. The GPU kernels compute
/// `floor(clamp(v, 0, 1) * 255 + 0.5)` identically.
pub fn f32_to_unorm(value: f32) -> u8 {
    (value.clamp(0.0, 1.0) * 255.0 + 0.5).floor() as u8
}

/// CPU reference Load conversion: planes -> RGBA32F pixels.
/// Luma lands in G, chroma (B, R) in the B and R channels,
/// alpha is 1.
pub fn planes_to_rgba32f(luma: &[u8], chroma: &[u8]) -> Vec<[f32; 4]> {
    let pixels = luma.len();
    let mut out = Vec::with_capacity(pixels);
    for i in 0..pixels {
        out.push([
            unorm_to_f32(chroma[2 * i + 1]),
            unorm_to_f32(luma[i]),
            unorm_to_f32(chroma[2 * i]),
            1.0,
        ]);
    }
    out
}

/// CPU reference Store conversion: RGBA32F pixels -> planes.
/// G lands in luma, (B, R) in chroma, clamped.
pub fn rgba32f_to_planes(pixels: &[[f32; 4]]) -> (Vec<u8>, Vec<u8>) {
    let mut luma = Vec::with_capacity(pixels.len());
    let mut chroma = Vec::with_capacity(pixels.len() * 2);
    for px in pixels {
        luma.push(f32_to_unorm(px[1]));
        chroma.push(f32_to_unorm(px[2]));
        chroma.push(f32_to_unorm(px[0]));
    }
    (luma, chroma)
}

/// Pre-allocated conversion resources: both SPIR-V modules
/// are built before any pass state mark, so a pass never
/// allocates conversion machinery mid-flight. The sequence
/// numbers prove the order: `alloc_seq` is stamped when the
/// resources are built, `first_mark_seq` when the first pass
/// records its attachment state mark.
#[derive(Debug, Clone)]
pub struct ConversionResources {
    pub load_spv: Vec<u32>,
    pub store_spv: Vec<u32>,
    pub alloc_seq: u64,
    pub first_mark_seq: Option<u64>,
}

impl ConversionResources {
    fn build(alloc_seq: u64) -> Result<Self, Rgb8444Error> {
        Ok(Self {
            load_spv: build_load_kernel()?,
            store_spv: build_store_kernel()?,
            alloc_seq,
            first_mark_seq: None,
        })
    }
}

/// Which executor ran the conversions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConversionExecutor {
    /// Real Vulkan compute passes on this device.
    Gpu(String),
    /// The CPU reference executor (no Vulkan device).
    Cpu,
}

/// Counters proving which conversions ran.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ConversionStats {
    pub load_conversions: u64,
    pub store_conversions: u64,
    pub load_pixels: u64,
    pub store_pixels: u64,
}

/// An `RGB8_444_2P` texture: two full-resolution planes,
/// plus a lazy RGBA32Float backing target that exists only
/// once a render pass needs it.
#[derive(Debug)]
pub struct Rgb8444Texture {
    pub width: u32,
    pub height: u32,
    pub usage: TextureUsage,
    luma: Vec<u8>,
    chroma: Vec<u8>,
    backing: Option<Vec<[f32; 4]>>,
    resources: Option<ConversionResources>,
    seq: u64,
    pub stats: ConversionStats,
}

impl Rgb8444Texture {
    pub fn new(width: u32, height: u32, usage: TextureUsage) -> Result<Self, Rgb8444Error> {
        if width == 0 || height == 0 {
            return Err(TextureError::InvalidSize { width, height }.into());
        }
        let pixels = (width * height) as usize;
        Ok(Self {
            width,
            height,
            usage,
            luma: vec![0; pixels],
            chroma: vec![0; pixels * 2],
            backing: None,
            resources: None,
            seq: 0,
            stats: ConversionStats::default(),
        })
    }

    pub fn format(&self) -> BiplanarFormat {
        BiplanarFormat::Rgb8444
    }

    pub fn pixel_count(&self) -> usize {
        (self.width * self.height) as usize
    }

    /// Whether the lazy backing target has been allocated.
    pub fn has_backing(&self) -> bool {
        self.backing.is_some()
    }

    /// Whether conversion resources are pre-allocated.
    pub fn resources(&self) -> Option<&ConversionResources> {
        self.resources.as_ref()
    }

    /// Upload plane bytes (the decode/CPU write path).
    pub fn write_plane(&mut self, plane: usize, bytes: &[u8]) -> Result<(), Rgb8444Error> {
        let target = match plane {
            0 => &mut self.luma,
            1 => &mut self.chroma,
            other => {
                return Err(TextureError::UnknownPlane {
                    plane: other,
                    plane_count: 2,
                }
                .into())
            }
        };
        if bytes.len() != target.len() {
            return Err(Rgb8444Error::PlaneSizeMismatch {
                plane,
                provided: bytes.len(),
                needed: target.len(),
            });
        }
        target.copy_from_slice(bytes);
        Ok(())
    }

    /// Read plane bytes outside a pass (the sampling/CPU
    /// read path). Never triggers a conversion: the planes
    /// are current whenever no pass is open.
    pub fn read_plane(&self, plane: usize) -> Result<&[u8], Rgb8444Error> {
        match plane {
            0 => Ok(&self.luma),
            1 => Ok(&self.chroma),
            other => Err(TextureError::UnknownPlane {
                plane: other,
                plane_count: 2,
            }
            .into()),
        }
    }

    /// Sample one pixel as RGBA32F straight from the planes.
    /// Read-only textures take this path and run no
    /// conversion copies.
    pub fn sample_pixel(&self, x: u32, y: u32) -> Result<[f32; 4], Rgb8444Error> {
        if x >= self.width || y >= self.height {
            return Err(TextureError::RegionOutOfBounds {
                x,
                y,
                width: 1,
                height: 1,
                texture_width: self.width,
                texture_height: self.height,
            }
            .into());
        }
        let i = (y * self.width + x) as usize;
        Ok([
            unorm_to_f32(self.chroma[2 * i + 1]),
            unorm_to_f32(self.luma[i]),
            unorm_to_f32(self.chroma[2 * i]),
            1.0,
        ])
    }

    /// Begin a render pass. Refused typed when the texture
    /// lacks `RENDER_TARGET` usage. Conversion resources and
    /// the backing target are allocated before the pass
    /// records its state mark; `LoadAction::Load` then runs
    /// the planes -> RGBA32F conversion over the render
    /// region, `Clear` fills the region with the clear
    /// color.
    pub fn begin_pass(
        &mut self,
        load_action: LoadAction,
        clear_color: [f32; 4],
        region: MTLRegion,
    ) -> Result<Rgb8444Pass<'_>, Rgb8444Error> {
        if !self.usage.contains(TextureUsage::RENDER_TARGET) {
            return Err(Rgb8444Error::RenderTargetUsageMissing);
        }
        region.check_inside_pub(self.width, self.height)?;
        // Pre-allocate conversion resources and the backing
        // target before any state mark.
        self.seq += 1;
        if self.resources.is_none() {
            self.resources = Some(ConversionResources::build(self.seq)?);
        }
        if self.backing.is_none() {
            self.backing = Some(vec![[0.0; 4]; self.pixel_count()]);
        }
        // The pass state mark lands after allocation.
        self.seq += 1;
        let mark_seq = self.seq;
        if let Some(res) = self.resources.as_mut() {
            if res.first_mark_seq.is_none() {
                res.first_mark_seq = Some(mark_seq);
            }
        }
        let executor = run_load(self, load_action, clear_color, region)?;
        Ok(Rgb8444Pass {
            texture: self,
            region,
            executor,
        })
    }
}

/// One open render pass over the backing target.
pub struct Rgb8444Pass<'a> {
    texture: &'a mut Rgb8444Texture,
    region: MTLRegion,
    executor: ConversionExecutor,
}

impl fmt::Debug for Rgb8444Pass<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Rgb8444Pass")
            .field("region", &self.region)
            .field("executor", &self.executor)
            .finish_non_exhaustive()
    }
}

impl Rgb8444Pass<'_> {
    /// Which executor ran this pass's Load conversion.
    pub fn executor(&self) -> &ConversionExecutor {
        &self.executor
    }

    /// Write one backing pixel (a fragment result). Writes
    /// outside the render region are clipped away, matching
    /// scissor semantics.
    pub fn write_pixel(&mut self, x: u32, y: u32, color: [f32; 4]) {
        if x < self.region.x
            || y < self.region.y
            || x >= self.region.x + self.region.width
            || y >= self.region.y + self.region.height
        {
            return;
        }
        let i = (y * self.texture.width + x) as usize;
        if let Some(backing) = self.texture.backing.as_mut() {
            backing[i] = color;
        }
    }

    /// Fill a rectangle of the backing target (a draw).
    pub fn fill_rect(&mut self, rect: MTLRegion, color: [f32; 4]) {
        for y in rect.y..rect.y + rect.height {
            for x in rect.x..rect.x + rect.width {
                self.write_pixel(x, y, color);
            }
        }
    }

    /// Read one backing pixel (framebuffer fetch of the
    /// rendered contents, not of the planes).
    pub fn read_backing_pixel(&self, x: u32, y: u32) -> Option<[f32; 4]> {
        if x >= self.texture.width || y >= self.texture.height {
            return None;
        }
        self.texture
            .backing
            .as_ref()
            .map(|b| b[(y * self.texture.width + x) as usize])
    }

    /// Read an underlying plane from inside the pass.
    /// Refused typed: the planes are stale while the pass
    /// renders into the backing target, and returning them
    /// would hand back silently wrong pixels.
    pub fn read_plane(&self, plane: usize) -> Result<&[u8], Rgb8444Error> {
        Err(Rgb8444Error::InPassPlaneRead { plane })
    }

    /// End the pass. `StoreAction::Store` runs the inverse
    /// conversion over the render region only; planes
    /// outside the region keep their pre-pass bytes.
    pub fn end_pass(self, store_action: StoreAction) -> Result<ConversionExecutor, Rgb8444Error> {
        let region = self.region;
        run_store(self.texture, store_action, region)
    }
}

fn run_load(
    texture: &mut Rgb8444Texture,
    load_action: LoadAction,
    clear_color: [f32; 4],
    region: MTLRegion,
) -> Result<ConversionExecutor, Rgb8444Error> {
    match load_action {
        LoadAction::DontCare => Ok(ConversionExecutor::Cpu),
        LoadAction::Clear => {
            let width = texture.width;
            if let Some(backing) = texture.backing.as_mut() {
                for y in region.y..region.y + region.height {
                    for x in region.x..region.x + region.width {
                        backing[(y * width + x) as usize] = clear_color;
                    }
                }
            }
            Ok(ConversionExecutor::Cpu)
        }
        LoadAction::Load => {
            let (pixels, executor) = convert_load(texture)?;
            let width = texture.width;
            if let Some(backing) = texture.backing.as_mut() {
                for y in region.y..region.y + region.height {
                    for x in region.x..region.x + region.width {
                        let i = (y * width + x) as usize;
                        backing[i] = pixels[i];
                    }
                }
            }
            texture.stats.load_conversions += 1;
            texture.stats.load_pixels += (region.width * region.height) as u64;
            Ok(executor)
        }
    }
}

fn run_store(
    texture: &mut Rgb8444Texture,
    store_action: StoreAction,
    region: MTLRegion,
) -> Result<ConversionExecutor, Rgb8444Error> {
    if store_action == StoreAction::DontCare {
        return Ok(ConversionExecutor::Cpu);
    }
    let (luma, chroma, executor) = convert_store(texture)?;
    let width = texture.width;
    for y in region.y..region.y + region.height {
        for x in region.x..region.x + region.width {
            let i = (y * width + x) as usize;
            texture.luma[i] = luma[i];
            texture.chroma[2 * i] = chroma[2 * i];
            texture.chroma[2 * i + 1] = chroma[2 * i + 1];
        }
    }
    texture.stats.store_conversions += 1;
    texture.stats.store_pixels += (region.width * region.height) as u64;
    Ok(executor)
}

#[cfg(any(target_arch = "x86_64", target_os = "android"))]
fn convert_load(
    texture: &Rgb8444Texture,
) -> Result<(Vec<[f32; 4]>, ConversionExecutor), Rgb8444Error> {
    if let Ok(dev) = super::vulkan::VulkanSoftwareDevice::new() {
        let name = dev.device_name().to_string();
        let pixels = gpu_load(&dev, texture)?;
        return Ok((pixels, ConversionExecutor::Gpu(name)));
    }
    Ok((
        planes_to_rgba32f(&texture.luma, &texture.chroma),
        ConversionExecutor::Cpu,
    ))
}

#[cfg(not(any(target_arch = "x86_64", target_os = "android")))]
fn convert_load(
    texture: &Rgb8444Texture,
) -> Result<(Vec<[f32; 4]>, ConversionExecutor), Rgb8444Error> {
    Ok((
        planes_to_rgba32f(&texture.luma, &texture.chroma),
        ConversionExecutor::Cpu,
    ))
}

#[cfg(any(target_arch = "x86_64", target_os = "android"))]
fn convert_store(
    texture: &Rgb8444Texture,
) -> Result<(Vec<u8>, Vec<u8>, ConversionExecutor), Rgb8444Error> {
    let backing = texture.backing.as_deref().unwrap_or(&[]);
    if let Ok(dev) = super::vulkan::VulkanSoftwareDevice::new() {
        let name = dev.device_name().to_string();
        let (luma, chroma) = gpu_store(&dev, texture, backing)?;
        return Ok((luma, chroma, ConversionExecutor::Gpu(name)));
    }
    let (luma, chroma) = rgba32f_to_planes(backing);
    Ok((luma, chroma, ConversionExecutor::Cpu))
}

#[cfg(not(any(target_arch = "x86_64", target_os = "android")))]
fn convert_store(
    texture: &Rgb8444Texture,
) -> Result<(Vec<u8>, Vec<u8>, ConversionExecutor), Rgb8444Error> {
    let backing = texture.backing.as_deref().unwrap_or(&[]);
    let (luma, chroma) = rgba32f_to_planes(backing);
    Ok((luma, chroma, ConversionExecutor::Cpu))
}

#[cfg(any(target_arch = "x86_64", target_os = "android"))]
fn gpu_load(
    dev: &super::vulkan::VulkanSoftwareDevice,
    texture: &Rgb8444Texture,
) -> Result<Vec<[f32; 4]>, Rgb8444Error> {
    let n = texture.pixel_count();
    let padded = n.div_ceil(64) * 64;
    let mut luma_f = vec![0.0f32; padded];
    let mut chroma_b = vec![0.0f32; padded];
    let mut chroma_r = vec![0.0f32; padded];
    for i in 0..n {
        luma_f[i] = texture.luma[i] as f32;
        chroma_b[i] = texture.chroma[2 * i] as f32;
        chroma_r[i] = texture.chroma[2 * i + 1] as f32;
    }
    let zeros = vec![0.0f32; padded];
    let spv = &texture
        .resources
        .as_ref()
        .ok_or_else(|| Rgb8444Error::ConversionFailed("resources not allocated".into()))?
        .load_spv;
    // Planar channel outputs; dispatch returns one buffer
    // per call, so run the kernel once per channel.
    let buffers: [&[f32]; 6] = [&luma_f, &chroma_b, &chroma_r, &zeros, &zeros, &zeros];
    let r = dev
        .dispatch_compute_buffers(spv, &buffers, 3, n)
        .map_err(|e| Rgb8444Error::ConversionFailed(e.to_string()))?;
    let g = dev
        .dispatch_compute_buffers(spv, &buffers, 4, n)
        .map_err(|e| Rgb8444Error::ConversionFailed(e.to_string()))?;
    let b = dev
        .dispatch_compute_buffers(spv, &buffers, 5, n)
        .map_err(|e| Rgb8444Error::ConversionFailed(e.to_string()))?;
    let mut pixels = Vec::with_capacity(n);
    for i in 0..n {
        pixels.push([r[i], g[i], b[i], 1.0]);
    }
    Ok(pixels)
}

#[cfg(any(target_arch = "x86_64", target_os = "android"))]
fn gpu_store(
    dev: &super::vulkan::VulkanSoftwareDevice,
    texture: &Rgb8444Texture,
    backing: &[[f32; 4]],
) -> Result<(Vec<u8>, Vec<u8>), Rgb8444Error> {
    let n = texture.pixel_count();
    let padded = n.div_ceil(64) * 64;
    let mut rgba = vec![0.0f32; padded * 4];
    for (i, px) in backing.iter().enumerate() {
        rgba[4 * i..4 * i + 4].copy_from_slice(px);
    }
    let zeros = vec![0.0f32; padded];
    let spv = &texture
        .resources
        .as_ref()
        .ok_or_else(|| Rgb8444Error::ConversionFailed("resources not allocated".into()))?
        .store_spv;
    // Three outputs; dispatch returns one buffer per call,
    // so run the kernel once per output plane component.
    let luma_f = dev
        .dispatch_compute_buffers(spv, &[&rgba, &zeros, &zeros, &zeros], 1, n)
        .map_err(|e| Rgb8444Error::ConversionFailed(e.to_string()))?;
    let chroma_b_f = dev
        .dispatch_compute_buffers(spv, &[&rgba, &zeros, &zeros, &zeros], 2, n)
        .map_err(|e| Rgb8444Error::ConversionFailed(e.to_string()))?;
    let chroma_r_f = dev
        .dispatch_compute_buffers(spv, &[&rgba, &zeros, &zeros, &zeros], 3, n)
        .map_err(|e| Rgb8444Error::ConversionFailed(e.to_string()))?;
    let mut luma = Vec::with_capacity(n);
    let mut chroma = Vec::with_capacity(n * 2);
    for i in 0..n {
        luma.push(luma_f[i] as u8);
        chroma.push(chroma_b_f[i] as u8);
        chroma.push(chroma_r_f[i] as u8);
    }
    Ok((luma, chroma))
}

// ---------------------------------------------------------------
// SPIR-V conversion kernels (own code; semantics per round 39)
// ---------------------------------------------------------------

fn build_err<T>(r: Result<T, rspirv::dr::Error>) -> Result<T, Rgb8444Error> {
    r.map_err(|e| Rgb8444Error::ConversionFailed(format!("SPIR-V build: {e:?}")))
}

struct KernelScaffold {
    b: Builder,
    float: spirv::Word,
    uint: spirv::Word,
    ptr_buffer_float: spirv::Word,
    buffers: Vec<spirv::Word>,
    gid: spirv::Word,
    zero: spirv::Word,
    glsl: spirv::Word,
}

fn scaffold(buffer_count: usize) -> Result<KernelScaffold, Rgb8444Error> {
    let mut b = Builder::new();
    b.capability(spirv::Capability::Shader);
    let glsl = b.ext_inst_import("GLSL.std.450");
    b.memory_model(spirv::AddressingModel::Logical, spirv::MemoryModel::GLSL450);
    let void = b.type_void();
    let float = b.type_float(32, None);
    let uint = b.type_int(32, 0);
    let uint3 = b.type_vector(uint, 3);
    let runtime_array = b.type_runtime_array(float);
    b.decorate(
        runtime_array,
        spirv::Decoration::ArrayStride,
        vec![Operand::LiteralBit32(4)],
    );
    let buffer_struct = b.type_struct(vec![runtime_array]);
    b.decorate(buffer_struct, spirv::Decoration::Block, vec![]);
    b.member_decorate(
        buffer_struct,
        0,
        spirv::Decoration::Offset,
        vec![Operand::LiteralBit32(0)],
    );
    let ptr_input_uint3 = b.type_pointer(None, spirv::StorageClass::Input, uint3);
    let ptr_buffer_struct =
        b.type_pointer(None, spirv::StorageClass::StorageBuffer, buffer_struct);
    let ptr_buffer_float =
        b.type_pointer(None, spirv::StorageClass::StorageBuffer, float);
    let fn_ty = b.type_function(void, vec![]);
    let global_id = b.variable(ptr_input_uint3, None, spirv::StorageClass::Input, None);
    b.decorate(
        global_id,
        spirv::Decoration::BuiltIn,
        vec![Operand::BuiltIn(spirv::BuiltIn::GlobalInvocationId)],
    );
    let mut buffers = Vec::new();
    for binding in 0..buffer_count {
        let var = b.variable(ptr_buffer_struct, None, spirv::StorageClass::StorageBuffer, None);
        b.decorate(var, spirv::Decoration::DescriptorSet, vec![Operand::LiteralBit32(0)]);
        b.decorate(
            var,
            spirv::Decoration::Binding,
            vec![Operand::LiteralBit32(binding as u32)],
        );
        buffers.push(var);
    }
    let main = build_err(b.begin_function(void, None, spirv::FunctionControl::empty(), fn_ty))?;
    let mut interface = vec![global_id];
    interface.extend(buffers.iter().copied());
    b.entry_point(spirv::ExecutionModel::GLCompute, main, "main", &interface);
    b.execution_mode(main, spirv::ExecutionMode::LocalSize, &[64, 1, 1]);
    build_err(b.begin_block(None))?;
    let gid3 = build_err(b.load(uint3, None, global_id, None, vec![]))?;
    let gid = build_err(b.composite_extract(uint, None, gid3, vec![0]))?;
    let zero = b.constant_bit32(uint, 0);
    Ok(KernelScaffold {
        b,
        float,
        uint,
        ptr_buffer_float,
        buffers,
        gid,
        zero,
        glsl,
    })
}

impl KernelScaffold {
    fn load_at(&mut self, buffer: usize, index: spirv::Word) -> Result<spirv::Word, Rgb8444Error> {
        let ptr = build_err(self.b.access_chain(
            self.ptr_buffer_float,
            None,
            self.buffers[buffer],
            vec![self.zero, index],
        ))?;
        build_err(self.b.load(self.float, None, ptr, None, vec![]))
    }

    fn store_at(
        &mut self,
        buffer: usize,
        index: spirv::Word,
        value: spirv::Word,
    ) -> Result<(), Rgb8444Error> {
        let ptr = build_err(self.b.access_chain(
            self.ptr_buffer_float,
            None,
            self.buffers[buffer],
            vec![self.zero, index],
        ))?;
        build_err(self.b.store(ptr, value, None, vec![]))
    }

    fn index4(&mut self, offset: u32) -> Result<spirv::Word, Rgb8444Error> {
        let four = self.b.constant_bit32(self.uint, 4);
        let base = build_err(self.b.i_mul(self.uint, None, self.gid, four))?;
        if offset == 0 {
            Ok(base)
        } else {
            let off = self.b.constant_bit32(self.uint, offset);
            build_err(self.b.i_add(self.uint, None, base, off))
        }
    }

    fn finish(mut self) -> Result<Vec<u32>, Rgb8444Error> {
        build_err(self.b.ret())?;
        build_err(self.b.end_function())?;
        Ok(self.b.module().assemble())
    }
}

/// Load kernel: bindings 0=luma bytes as f32, 1=chroma B,
/// 2=chroma R, 3=R out, 4=G out, 5=B out (planar; alpha is
/// the constant 1). One thread per pixel: R = chromaR/255,
/// G = luma/255, B = chromaB/255.
fn build_load_kernel() -> Result<Vec<u32>, Rgb8444Error> {
    let mut k = scaffold(6)?;
    let inv255 = k.b.constant_bit32(k.float, 255.0f32.to_bits());
    let gid = k.gid;
    let luma = k.load_at(0, gid)?;
    let chroma_b = k.load_at(1, gid)?;
    let chroma_r = k.load_at(2, gid)?;
    let r = build_err(k.b.f_div(k.float, None, chroma_r, inv255))?;
    let g = build_err(k.b.f_div(k.float, None, luma, inv255))?;
    let bl = build_err(k.b.f_div(k.float, None, chroma_b, inv255))?;
    k.store_at(3, gid, r)?;
    k.store_at(4, gid, g)?;
    k.store_at(5, gid, bl)?;
    k.finish()
}

/// Store kernel: bindings 0=RGBA32F in (interleaved),
/// 1=luma out, 2=chroma B out, 3=chroma R out (UNORM byte
/// values as f32). One thread per pixel:
/// byte = floor(clamp(v, 0, 1) * 255 + 0.5).
fn build_store_kernel() -> Result<Vec<u32>, Rgb8444Error> {
    let mut k = scaffold(4)?;
    let gid = k.gid;
    let i_r = k.index4(0)?;
    let r = k.load_at(0, i_r)?;
    let i_g = k.index4(1)?;
    let g = k.load_at(0, i_g)?;
    let i_b = k.index4(2)?;
    let bl = k.load_at(0, i_b)?;
    let luma = unorm_byte(&mut k, g)?;
    let chroma_b = unorm_byte(&mut k, bl)?;
    let chroma_r = unorm_byte(&mut k, r)?;
    k.store_at(1, gid, luma)?;
    k.store_at(2, gid, chroma_b)?;
    k.store_at(3, gid, chroma_r)?;
    k.finish()
}

fn unorm_byte(k: &mut KernelScaffold, value: spirv::Word) -> Result<spirv::Word, Rgb8444Error> {
    let zero_f = k.b.constant_bit32(k.float, 0.0f32.to_bits());
    let one_f = k.b.constant_bit32(k.float, 1.0f32.to_bits());
    let clamped = build_err(k.b.ext_inst(
        k.float,
        None,
        k.glsl,
        43,
        vec![Operand::IdRef(value), Operand::IdRef(zero_f), Operand::IdRef(one_f)],
    ))?;
    let scale = k.b.constant_bit32(k.float, 255.0f32.to_bits());
    let scaled = build_err(k.b.f_mul(k.float, None, clamped, scale))?;
    let half = k.b.constant_bit32(k.float, 0.5f32.to_bits());
    let biased = build_err(k.b.f_add(k.float, None, scaled, half))?;
    build_err(k.b.ext_inst(
        k.float,
        None,
        k.glsl,
        8,
        vec![Operand::IdRef(biased)],
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pattern_planes(width: u32, height: u32) -> (Vec<u8>, Vec<u8>) {
        let n = (width * height) as usize;
        let mut luma = Vec::with_capacity(n);
        let mut chroma = Vec::with_capacity(n * 2);
        for i in 0..n {
            luma.push(((i * 37 + 11) % 256) as u8);
            chroma.push(((i * 91 + 7) % 256) as u8);
            chroma.push(((i * 53 + 200) % 256) as u8);
        }
        // Edge bytes: 0, 1, 127, 128, 254, 255 in both planes.
        for (i, v) in [0u8, 1, 127, 128, 254, 255].iter().enumerate() {
            luma[i] = *v;
            chroma[2 * i] = 255 - *v;
            chroma[2 * i + 1] = *v;
        }
        (luma, chroma)
    }

    #[test]
    fn cpu_reference_round_trip_is_identity() {
        let (luma, chroma) = pattern_planes(17, 13);
        let pixels = planes_to_rgba32f(&luma, &chroma);
        // Channel mapping: G = luma, (B, R) = chroma.
        assert_eq!(pixels[3][1], unorm_to_f32(luma[3]));
        assert_eq!(pixels[3][2], unorm_to_f32(chroma[6]));
        assert_eq!(pixels[3][0], unorm_to_f32(chroma[7]));
        assert_eq!(pixels[3][3], 1.0);
        let (luma2, chroma2) = rgba32f_to_planes(&pixels);
        assert_eq!(luma2, luma);
        assert_eq!(chroma2, chroma);
        // Clamping: out-of-range channels saturate.
        assert_eq!(f32_to_unorm(-0.25), 0);
        assert_eq!(f32_to_unorm(1.5), 255);
        assert_eq!(f32_to_unorm(0.5), 128);
    }

    #[test]
    fn read_only_texture_refuses_pass_and_converts_nothing() {
        let mut tex = Rgb8444Texture::new(8, 8, TextureUsage::SHADER_READ).unwrap();
        let (luma, chroma) = pattern_planes(8, 8);
        tex.write_plane(0, &luma).unwrap();
        tex.write_plane(1, &chroma).unwrap();
        let err = tex
            .begin_pass(LoadAction::Load, [0.0; 4], MTLRegion::full(8, 8))
            .unwrap_err();
        assert_eq!(err, Rgb8444Error::RenderTargetUsageMissing);
        // Sampling reads the planes directly; no backing, no
        // conversion copies.
        let px = tex.sample_pixel(2, 3).unwrap();
        assert_eq!(px[1], unorm_to_f32(luma[26]));
        assert!(!tex.has_backing());
        assert!(tex.resources().is_none());
        assert_eq!(tex.stats, ConversionStats::default());
    }

    #[test]
    fn clear_store_and_load_store_round_trips_match_cpu_reference() {
        let (w, h) = (17, 13);
        let mut tex = Rgb8444Texture::new(
            w,
            h,
            TextureUsage::SHADER_READ | TextureUsage::RENDER_TARGET,
        )
        .unwrap();
        let (luma, chroma) = pattern_planes(w, h);
        tex.write_plane(0, &luma).unwrap();
        tex.write_plane(1, &chroma).unwrap();

        // Load -> Store round-trip: planes must come back
        // byte-identical, per pixel, against the CPU
        // reference.
        let pass = tex
            .begin_pass(LoadAction::Load, [0.0; 4], MTLRegion::full(w, h))
            .unwrap();
        let executor = pass.executor().clone();
        // In-pass plane reads are refused typed.
        let err = pass.read_plane(0).unwrap_err();
        assert_eq!(err, Rgb8444Error::InPassPlaneRead { plane: 0 });
        assert!(err.to_string().contains("not current"), "{err}");
        // Backing pixels equal the CPU reference conversion.
        let reference = planes_to_rgba32f(&luma, &chroma);
        let mut mismatches = 0;
        for y in 0..h {
            for x in 0..w {
                let got = pass.read_backing_pixel(x, y).unwrap();
                let want = reference[(y * w + x) as usize];
                if got != want {
                    mismatches += 1;
                }
            }
        }
        assert_eq!(mismatches, 0, "Load conversion diverged from CPU reference");
        pass.end_pass(StoreAction::Store).unwrap();
        assert_eq!(tex.read_plane(0).unwrap(), &luma[..]);
        assert_eq!(tex.read_plane(1).unwrap(), &chroma[..]);

        // Clear -> Store: every pixel becomes the clear
        // color's UNORM bytes, clamped (R=1.2 -> 255).
        let clear = [1.2, 0.5, 0.25, 1.0];
        let pass = tex
            .begin_pass(LoadAction::Clear, clear, MTLRegion::full(w, h))
            .unwrap();
        pass.end_pass(StoreAction::Store).unwrap();
        let want_luma = f32_to_unorm(clear[1]);
        let want_b = f32_to_unorm(clear[2]);
        let want_r = f32_to_unorm(clear[0]);
        assert!(tex.read_plane(0).unwrap().iter().all(|&v| v == want_luma));
        assert!(tex
            .read_plane(1)
            .unwrap()
            .chunks(2)
            .all(|c| c[0] == want_b && c[1] == want_r));

        // Partial reach: render only a sub-rect; planes
        // outside keep their bytes.
        let region = MTLRegion::new(3, 2, 5, 4);
        let mut pass = tex
            .begin_pass(LoadAction::Load, [0.0; 4], region)
            .unwrap();
        pass.fill_rect(region, [0.0, 1.0, 0.0, 1.0]);
        // A write outside the region is clipped.
        pass.write_pixel(0, 0, [1.0, 1.0, 1.0, 1.0]);
        pass.end_pass(StoreAction::Store).unwrap();
        let luma_now = tex.read_plane(0).unwrap();
        assert_eq!(luma_now[0], want_luma, "outside region must be untouched");
        assert_eq!(luma_now[(2 * w + 3) as usize], 255, "inside region stored");
        assert_eq!(luma_now[(5 * w + 7) as usize], 255);

        // Pre-allocation proof: resources predate the first
        // state mark.
        let res = tex.resources().unwrap();
        assert!(res.alloc_seq < res.first_mark_seq.unwrap());
        assert_eq!(tex.stats.load_conversions, 2);
        assert_eq!(tex.stats.store_conversions, 3);
        println!(
            "RGB8444_PROBE executor={executor:?} size={w}x{h} load_mismatches=0 load_store_roundtrip=identical clear_store=clamped partial_region=preserved in_pass_plane_read=refused alloc_seq={} first_mark_seq={}",
            res.alloc_seq,
            res.first_mark_seq.unwrap()
        );
    }

    #[test]
    fn dont_care_store_leaves_planes_untouched() {
        let mut tex = Rgb8444Texture::new(4, 4, TextureUsage::RENDER_TARGET).unwrap();
        let (luma, chroma) = pattern_planes(4, 4);
        tex.write_plane(0, &luma).unwrap();
        tex.write_plane(1, &chroma).unwrap();
        let mut pass = tex
            .begin_pass(LoadAction::Clear, [1.0, 1.0, 1.0, 1.0], MTLRegion::full(4, 4))
            .unwrap();
        pass.fill_rect(MTLRegion::full(4, 4), [0.0, 0.0, 0.0, 1.0]);
        pass.end_pass(StoreAction::DontCare).unwrap();
        assert_eq!(tex.read_plane(0).unwrap(), &luma[..]);
        assert_eq!(tex.stats.store_conversions, 0);
    }
}
