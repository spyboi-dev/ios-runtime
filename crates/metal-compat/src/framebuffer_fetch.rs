//! Framebuffer fetch through an attachment shadow.
//!
//! Metal framebuffer fetch lets a fragment shader read the
//! current color attachment value at its own pixel (a
//! `[[color(0)]]` parameter). The round-18 rule (iDroid
//! #85 semantics, GPL-3.0 oracle only; see
//! `docs/reference/idroid.md`): prefer the attachment
//! shadow for fetches when the target can be sampled, keep
//! the in-place path only for targets that cannot use a
//! shadow, and keep split fetches in place. In-place
//! fetches produced rounded-corner artifacts on the
//! subpass path, which is why the shadow wins.
//!
//! This module implements the shadow path for a single
//! color attachment:
//!
//! - Before a draw whose fragment shader fetches the
//!   attachment, the renderer copies the attachment into a
//!   sampled shadow image and binds the shadow as the
//!   fetch source (descriptor set 0, binding
//!   [`FETCH_BINDING`]). The shadow refreshes per fetching
//!   draw whenever an earlier draw wrote the attachment,
//!   so a fetch sees the attachment as of that draw,
//!   including earlier draws in the pass
//!   (rasterization-order semantics).
//! - The refresh barrier site consults
//!   [`InPlaceAttachmentReadGate`]: with
//!   `VK_EXT_rasterization_order_attachment_access`
//!   active, only the load-to-first-read barrier is
//!   emitted and later per-draw barriers are skipped
//!   (round-19 rule). The shadow copy itself is data
//!   movement and always runs when the shadow is stale;
//!   the gate governs the redundant barrier around it.
//! - A fetch the shadow cannot serve is refused with a
//!   typed [`FetchError`], never served stale or zero
//!   data: split fetches and depth/stencil fetches are
//!   recorded follow-ups, and a target format that cannot
//!   be sampled has no in-place path in this slice.
//!
//! The probe shape is the round-23 rounded-card case: a
//! translucent rounded card fetches the seeded background,
//! returns it unchanged at zero coverage, and composites
//! by coverage at the curved boundary. [`render_card_cpu`]
//! is the CPU reference every pixel is checked against,
//! in BGRA8Unorm and RGBA16Float; [`rounded_card_shaders`]
//! builds the matching SPIR-V (fetch via `OpImageFetch`
//! at `gl_FragCoord`, the same SDF coverage math).
//!
//! Note: `InPlaceAttachmentReadGate` also exists on the
//! unmerged `verify/mali-optional-floor` branch
//! (`render_pass.rs`). This slice carries the gate here
//! so the fetch path can consult it from `main`; the
//! parent reconciles the two copies at publish.

use rspirv::binary::Assemble;
use rspirv::dr::{Builder, Operand};
use rspirv::spirv;
use std::fmt;

/// Descriptor binding of the shadow fetch image (set 0).
/// Binding 0 stays the regular sampled texture.
pub const FETCH_BINDING: u32 = 1;

/// Color attachment formats the shadow fetch path serves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FetchTargetFormat {
    /// `MTLPixelFormatBGRA8Unorm` (Vulkan B8G8R8A8_UNORM).
    Bgra8Unorm,
    /// `MTLPixelFormatRGBA16Float` (Vulkan
    /// R16G16B16A16_SFLOAT).
    Rgba16Float,
}

impl FetchTargetFormat {
    pub fn name(self) -> &'static str {
        match self {
            Self::Bgra8Unorm => "BGRA8Unorm",
            Self::Rgba16Float => "RGBA16Float",
        }
    }

    pub fn bytes_per_texel(self) -> usize {
        match self {
            Self::Bgra8Unorm => 4,
            Self::Rgba16Float => 8,
        }
    }

    /// Encode one RGBA f32 pixel into the format's texel
    /// bytes (BGRA order for BGRA8Unorm, half floats in
    /// RGBA order for RGBA16Float).
    pub fn encode_pixel(self, rgba: [f32; 4]) -> [u8; 8] {
        let mut out = [0u8; 8];
        match self {
            Self::Bgra8Unorm => {
                out[0] = quantize_unorm8(rgba[2]);
                out[1] = quantize_unorm8(rgba[1]);
                out[2] = quantize_unorm8(rgba[0]);
                out[3] = quantize_unorm8(rgba[3]);
            }
            Self::Rgba16Float => {
                for (i, &v) in rgba.iter().enumerate() {
                    out[i * 2..i * 2 + 2].copy_from_slice(&f32_to_f16(v).to_le_bytes());
                }
            }
        }
        out
    }

    /// Decode one texel back to RGBA f32, the value a
    /// fetch of that texel returns in the shader.
    pub fn decode_pixel(self, texel: &[u8]) -> [f32; 4] {
        match self {
            Self::Bgra8Unorm => [
                texel[2] as f32 / 255.0,
                texel[1] as f32 / 255.0,
                texel[0] as f32 / 255.0,
                texel[3] as f32 / 255.0,
            ],
            Self::Rgba16Float => {
                let mut out = [0.0f32; 4];
                for (i, v) in out.iter_mut().enumerate() {
                    *v = f16_to_f32(u16::from_le_bytes([texel[i * 2], texel[i * 2 + 1]]));
                }
                out
            }
        }
    }

    /// The value a fetch sees for a background pixel: the
    /// background stored in the attachment, read back.
    /// BGRA8 quantizes to 8 bits; RGBA16F rounds to half
    /// precision. The CPU reference applies this so its
    /// composites match what the GPU shader computed.
    pub fn fetched_value(self, rgba: [f32; 4]) -> [f32; 4] {
        self.decode_pixel(&self.encode_pixel(rgba))
    }
}

/// Quantize to unorm8 the way a Vulkan UNORM attachment
/// store does: clamp, scale, round to nearest.
pub fn quantize_unorm8(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// Convert f32 to IEEE 754 half precision bits,
/// round-to-nearest-even, with subnormals, infinities,
/// and NaN preserved.
pub fn f32_to_f16(v: f32) -> u16 {
    let bits = v.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xff) as i32;
    let frac = bits & 0x7f_ffff;
    if exp == 0xff {
        // Inf or NaN.
        return sign | 0x7c00 | if frac != 0 { 0x200 } else { 0 };
    }
    let e = exp - 127 + 15;
    if e >= 0x1f {
        return sign | 0x7c00;
    }
    if e <= 0 {
        if e < -10 {
            return sign;
        }
        // Subnormal half: shift the implicit-1 mantissa.
        let m = frac | 0x80_0000;
        let shift = (14 - e) as u32;
        let mut half = (m >> shift) as u16;
        let rem = m & ((1u32 << shift) - 1);
        let halfway = 1u32 << (shift - 1);
        if rem > halfway || (rem == halfway && half & 1 == 1) {
            half += 1;
        }
        return sign | half;
    }
    let mut half = sign | ((e as u16) << 10) | ((frac >> 13) as u16);
    let rem = frac & 0x1fff;
    if rem > 0x1000 || (rem == 0x1000 && half & 1 == 1) {
        half += 1;
    }
    half
}

/// Convert IEEE 754 half precision bits to f32.
pub fn f16_to_f32(h: u16) -> f32 {
    let sign = ((h as u32 & 0x8000) << 16) as i32;
    let exp = ((h >> 10) & 0x1f) as i32;
    let frac = (h & 0x3ff) as u32;
    let bits: u32 = if exp == 0x1f {
        ((sign as u32) | 0x7f80_0000) | (frac << 13)
    } else if exp == 0 {
        if frac == 0 {
            sign as u32
        } else {
            // Subnormal: normalize.
            let mut e = -14i32;
            let mut m = frac;
            while m & 0x400 == 0 {
                m <<= 1;
                e -= 1;
            }
            m &= 0x3ff;
            (sign as u32) | (((e + 127) as u32) << 23) | (m << 13)
        }
    } else {
        (sign as u32) | (((exp - 15 + 127) as u32) << 23) | (frac << 13)
    };
    f32::from_bits(bits)
}

/// Barrier-skip state for in-place attachment reads in
/// one render pass (round-19 rule). The first in-place
/// read after a pass begins emits its barrier (the
/// load-to-first-read barrier); with rasterization-order
/// attachment access active, later reads in the same
/// pass skip. Without it, every read emits. The flag
/// resets on pass begin and on interrupt/teardown, so an
/// interrupted pass never leaks a skipped barrier into
/// the next pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InPlaceAttachmentReadGate {
    rasterization_order_active: bool,
    in_place_first_pending: bool,
}

impl InPlaceAttachmentReadGate {
    pub fn new(rasterization_order_active: bool) -> Self {
        Self {
            rasterization_order_active,
            in_place_first_pending: true,
        }
    }

    pub fn rasterization_order_active(&self) -> bool {
        self.rasterization_order_active
    }

    /// A render pass begins: the first in-place read owes
    /// the load-to-first-read barrier again.
    pub fn begin_pass(&mut self) {
        self.in_place_first_pending = true;
    }

    /// The pass is interrupted (submission aborted, device
    /// lost, command buffer discarded): reset exactly
    /// like a fresh pass begin.
    pub fn interrupt(&mut self) {
        self.in_place_first_pending = true;
    }

    /// The device is torn down: same reset as interrupt.
    pub fn teardown(&mut self) {
        self.in_place_first_pending = true;
    }

    /// Whether the next in-place attachment read must emit
    /// its in-pass barrier.
    pub fn should_emit_barrier(&mut self) -> bool {
        if !self.rasterization_order_active {
            return true;
        }
        if self.in_place_first_pending {
            self.in_place_first_pending = false;
            true
        } else {
            false
        }
    }
}

/// How a fetch request is served.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FetchPlan {
    /// Copy the attachment to the sampled shadow before
    /// the fetching draw; the shader fetches the shadow.
    Shadow,
    /// No draw in the scene fetches; no shadow work.
    NoFetch,
}

/// Why a fetch request was refused. A refusal is typed
/// and final for the request: the renderer never
/// substitutes stale or zero data for a fetch it cannot
/// serve.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchError {
    /// The target format cannot be sampled on this
    /// device (no SAMPLED_IMAGE support alongside color
    /// attachment use), and this slice has no in-place
    /// path to fall back to.
    TargetNotSampleable { format: FetchTargetFormat },
    /// Split fetches stay in place (round-18 rule); the
    /// in-place path is a recorded follow-up.
    SplitFetchUnsupported,
    /// Depth/stencil fetch is a recorded follow-up; only
    /// single-attachment color fetch is implemented.
    DepthStencilFetchUnsupported,
    /// Only color attachment 0 can be fetched in this
    /// slice.
    AttachmentIndexUnsupported { index: u32 },
    /// The scene shape itself is invalid (sizes, draw
    /// data).
    InvalidScene(String),
    /// A Vulkan call failed while serving the fetch.
    Vulkan(String),
}

impl fmt::Display for FetchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TargetNotSampleable { format } => write!(
                f,
                "framebuffer fetch refused: {} target cannot be sampled and no in-place path exists",
                format.name()
            ),
            Self::SplitFetchUnsupported => write!(
                f,
                "framebuffer fetch refused: split fetches stay in place, which is not implemented"
            ),
            Self::DepthStencilFetchUnsupported => write!(
                f,
                "framebuffer fetch refused: depth/stencil fetch is not implemented"
            ),
            Self::AttachmentIndexUnsupported { index } => write!(
                f,
                "framebuffer fetch refused: only color attachment 0 can be fetched, got {index}"
            ),
            Self::InvalidScene(what) => {
                write!(f, "framebuffer fetch scene invalid: {what}")
            }
            Self::Vulkan(what) => write!(f, "framebuffer fetch Vulkan error: {what}"),
        }
    }
}

impl std::error::Error for FetchError {}

/// One fetch request, judged by [`plan_fetch`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FetchRequest {
    /// Color attachment index the shader fetches.
    pub attachment: u32,
    /// The fetch reads depth or stencil, not color.
    pub depth_stencil: bool,
    /// A split fetch (the fetch is split across draws).
    pub split: bool,
    /// The target format can be sampled on this device.
    pub target_can_be_sampled: bool,
    pub format: FetchTargetFormat,
}

/// Judge one fetch request by the round-18 rule: the
/// shadow serves every fetch whose target can be
/// sampled; anything the shadow cannot serve is refused
/// typed, because the in-place path does not exist in
/// this slice.
pub fn plan_fetch(request: &FetchRequest) -> Result<FetchPlan, FetchError> {
    if request.depth_stencil {
        return Err(FetchError::DepthStencilFetchUnsupported);
    }
    if request.attachment != 0 {
        return Err(FetchError::AttachmentIndexUnsupported {
            index: request.attachment,
        });
    }
    if request.split {
        return Err(FetchError::SplitFetchUnsupported);
    }
    if !request.target_can_be_sampled {
        return Err(FetchError::TargetNotSampleable {
            format: request.format,
        });
    }
    Ok(FetchPlan::Shadow)
}

/// What the framebuffer-fetch surface reports. Only the
/// implemented path is claimed: shadow fetch, single
/// color attachment, sampled targets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FramebufferFetchCapabilities {
    /// Shadow-attachment fetch of color attachment 0.
    pub shadow_fetch_single_attachment: bool,
    pub formats: Vec<&'static str>,
    pub depth_stencil_fetch: bool,
    pub split_fetch: bool,
    pub in_place_fetch: bool,
    pub note: &'static str,
}

pub fn framebuffer_fetch_capabilities() -> FramebufferFetchCapabilities {
    FramebufferFetchCapabilities {
        shadow_fetch_single_attachment: true,
        formats: vec!["BGRA8Unorm", "RGBA16Float"],
        depth_stencil_fetch: false,
        split_fetch: false,
        in_place_fetch: false,
        note: "shadow fetch of color attachment 0 on sampled targets; depth/stencil and split fetches refused typed",
    }
}

// ---------------------------------------------------------------
// Rounded-card probe: CPU reference and matching SPIR-V.
// ---------------------------------------------------------------

/// A translucent rounded card, in pixel space (origin
/// top-left, y down, matching the readback orientation).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RoundedCard {
    pub center: [f32; 2],
    pub half_extents: [f32; 2],
    pub corner_radius: f32,
    /// Straight (non-premultiplied) RGBA card color.
    pub color: [f32; 4],
}

/// Signed distance to the card's rounded rectangle at
/// pixel-space point `p` (negative inside).
pub fn rounded_card_sdf(card: &RoundedCard, p: [f32; 2]) -> f32 {
    let r = card.corner_radius;
    let q = [
        (p[0] - card.center[0]).abs() - (card.half_extents[0] - r),
        (p[1] - card.center[1]).abs() - (card.half_extents[1] - r),
    ];
    let outside = (q[0].max(0.0).powi(2) + q[1].max(0.0).powi(2)).sqrt();
    let inside = q[0].max(q[1]).min(0.0);
    outside + inside - r
}

/// Analytic coverage of the card at pixel-space point
/// `p`: 1 well inside, 0 well outside, a one-pixel ramp
/// across the curved boundary.
pub fn rounded_card_coverage(card: &RoundedCard, p: [f32; 2]) -> f32 {
    (0.5 - rounded_card_sdf(card, p)).clamp(0.0, 1.0)
}

/// Composite one pixel: the fetched background under the
/// card at `coverage`. At zero coverage the background
/// returns bit-exact (`a` is 0, so every term is
/// `bg * 1.0`).
pub fn composite_card_pixel(bg: [f32; 4], card: &RoundedCard, coverage: f32) -> [f32; 4] {
    let a = coverage * card.color[3];
    [
        card.color[0] * a + bg[0] * (1.0 - a),
        card.color[1] * a + bg[1] * (1.0 - a),
        card.color[2] * a + bg[2] * (1.0 - a),
        a + bg[3] * (1.0 - a),
    ]
}

/// CPU reference for the rounded-card probe: fetch each
/// background pixel (through the format roundtrip a real
/// fetch applies), composite the card by coverage, and
/// encode the result. `background` is RGBA f32,
/// row-major from the top. Returns encoded texels in
/// `format`.
pub fn render_card_cpu(
    width: u32,
    height: u32,
    background: &[f32],
    card: &RoundedCard,
    format: FetchTargetFormat,
) -> Vec<u8> {
    let bpp = format.bytes_per_texel();
    let mut out = vec![0u8; width as usize * height as usize * bpp];
    for y in 0..height {
        for x in 0..width {
            let idx = (y * width + x) as usize;
            let bg = [
                background[idx * 4],
                background[idx * 4 + 1],
                background[idx * 4 + 2],
                background[idx * 4 + 3],
            ];
            let fetched = format.fetched_value(bg);
            let coverage = rounded_card_coverage(card, [x as f32 + 0.5, y as f32 + 0.5]);
            let pixel = composite_card_pixel(fetched, card, coverage);
            out[idx * bpp..idx * bpp + bpp].copy_from_slice(&format.encode_pixel(pixel)[..bpp]);
        }
    }
    out
}

/// Push constants for the rounded-card fragment shader:
/// card color (vec4), center+half extents (vec4),
/// radius + viewport (vec4). 48 bytes. The renderer
/// flips `center.y` into Vulkan framebuffer space before
/// upload (see `vulkan::render_fetch_scene`); the CPU
/// reference keeps Metal orientation.
pub fn rounded_card_push_constants(card: &RoundedCard, width: u32, height: u32) -> [u8; 48] {
    let floats: [f32; 12] = [
        card.color[0],
        card.color[1],
        card.color[2],
        card.color[3],
        card.center[0],
        card.center[1],
        card.half_extents[0],
        card.half_extents[1],
        card.corner_radius,
        width as f32,
        height as f32,
        0.0,
    ];
    let mut out = [0u8; 48];
    for (i, v) in floats.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
    }
    out
}

/// SPIR-V for the probe draws: a passthrough vertex
/// shader (vec2 position at location 0) and the
/// rounded-card fragment shader. The fragment shader
/// fetches the shadow at `gl_FragCoord` with
/// `OpImageFetch` (descriptor set 0, binding
/// [`FETCH_BINDING`], a sampled image), computes the
/// same SDF coverage as [`rounded_card_coverage`], and
/// composites exactly like [`composite_card_pixel`].
pub fn rounded_card_shaders() -> (Vec<u32>, Vec<u32>) {
    (passthrough_vertex_spv(), rounded_card_fragment_spv())
}

/// SPIR-V for a solid-color fragment shader (push
/// constant vec4 at offset 0), used to seed the
/// attachment with an earlier draw so the probe proves
/// the shadow refresh sees it.
pub fn solid_color_shaders() -> (Vec<u32>, Vec<u32>) {
    (passthrough_vertex_spv(), solid_color_fragment_spv())
}

fn passthrough_vertex_spv() -> Vec<u32> {
    let mut b = Builder::new();
    b.set_version(1, 3);
    b.capability(spirv::Capability::Shader);
    let void = b.type_void();
    let float = b.type_float(32, None);
    let vec2 = b.type_vector(float, 2);
    let vec4 = b.type_vector(float, 4);
    let ptr_in = b.type_pointer(None, spirv::StorageClass::Input, vec2);
    let ptr_out = b.type_pointer(None, spirv::StorageClass::Output, vec4);
    let in_pos = b.variable(ptr_in, None, spirv::StorageClass::Input, None);
    b.decorate(
        in_pos,
        spirv::Decoration::Location,
        vec![Operand::LiteralBit32(0)],
    );
    let gl_pos = b.variable(ptr_out, None, spirv::StorageClass::Output, None);
    b.decorate(
        gl_pos,
        spirv::Decoration::BuiltIn,
        vec![Operand::BuiltIn(spirv::BuiltIn::Position)],
    );
    let fn_ty = b.type_function(void, vec![]);
    let main = b
        .begin_function(void, None, spirv::FunctionControl::empty(), fn_ty)
        .unwrap();
    b.entry_point(
        spirv::ExecutionModel::Vertex,
        main,
        "main",
        &[in_pos, gl_pos],
    );
    b.begin_block(None).unwrap();
    let pos = b.load(vec2, None, in_pos, None, vec![]).unwrap();
    let zero = b.constant_bit32(float, 0.0f32.to_bits());
    let one = b.constant_bit32(float, 1.0f32.to_bits());
    let x = b.composite_extract(float, None, pos, vec![0]).unwrap();
    let y = b.composite_extract(float, None, pos, vec![1]).unwrap();
    let clip = b
        .composite_construct(vec4, None, vec![x, y, zero, one])
        .unwrap();
    b.store(gl_pos, clip, None, vec![]).unwrap();
    b.ret().unwrap();
    b.end_function().unwrap();
    b.module().assemble()
}

fn solid_color_fragment_spv() -> Vec<u32> {
    let mut b = Builder::new();
    b.set_version(1, 3);
    b.capability(spirv::Capability::Shader);
    let void = b.type_void();
    let float = b.type_float(32, None);
    let vec4 = b.type_vector(float, 4);
    let pc_ty = b.type_struct(vec![vec4]);
    b.decorate(pc_ty, spirv::Decoration::Block, vec![]);
    b.member_decorate(
        pc_ty,
        0,
        spirv::Decoration::Offset,
        vec![Operand::LiteralBit32(0)],
    );
    let ptr_pc_struct = b.type_pointer(None, spirv::StorageClass::PushConstant, pc_ty);
    let ptr_pc_vec4 = b.type_pointer(None, spirv::StorageClass::PushConstant, vec4);
    let pc = b.variable(ptr_pc_struct, None, spirv::StorageClass::PushConstant, None);
    let ptr_out = b.type_pointer(None, spirv::StorageClass::Output, vec4);
    let out = b.variable(ptr_out, None, spirv::StorageClass::Output, None);
    b.decorate(
        out,
        spirv::Decoration::Location,
        vec![Operand::LiteralBit32(0)],
    );
    let fn_ty = b.type_function(void, vec![]);
    let main = b
        .begin_function(void, None, spirv::FunctionControl::empty(), fn_ty)
        .unwrap();
    b.entry_point(spirv::ExecutionModel::Fragment, main, "main", &[out, pc]);
    b.execution_mode(main, spirv::ExecutionMode::OriginUpperLeft, vec![]);
    b.begin_block(None).unwrap();
    let uint = b.type_int(32, 0);
    let zero = b.constant_bit32(uint, 0);
    let ptr = b.access_chain(ptr_pc_vec4, None, pc, vec![zero]).unwrap();
    let color = b.load(vec4, None, ptr, None, vec![]).unwrap();
    b.store(out, color, None, vec![]).unwrap();
    b.ret().unwrap();
    b.end_function().unwrap();
    b.module().assemble()
}

fn rounded_card_fragment_spv() -> Vec<u32> {
    let mut b = Builder::new();
    b.set_version(1, 3);
    b.capability(spirv::Capability::Shader);
    let glsl = b.ext_inst_import("GLSL.std.450");
    let void = b.type_void();
    let float = b.type_float(32, None);
    let uint = b.type_int(32, 0);
    let int = b.type_int(32, 1);
    let vec4 = b.type_vector(float, 4);
    let ivec2 = b.type_vector(int, 2);

    // Push constants: color, center+half, radius+viewport.
    let pc_ty = b.type_struct(vec![vec4, vec4, vec4]);
    b.decorate(pc_ty, spirv::Decoration::Block, vec![]);
    for i in 0..3u32 {
        b.member_decorate(
            pc_ty,
            i,
            spirv::Decoration::Offset,
            vec![Operand::LiteralBit32(i * 16)],
        );
    }
    let ptr_pc_struct = b.type_pointer(None, spirv::StorageClass::PushConstant, pc_ty);
    let ptr_pc_vec4 = b.type_pointer(None, spirv::StorageClass::PushConstant, vec4);
    let pc = b.variable(ptr_pc_struct, None, spirv::StorageClass::PushConstant, None);

    // Shadow fetch image: sampled image (2D, float),
    // set 0 binding FETCH_BINDING.
    let image_ty = b.type_image(
        float,
        spirv::Dim::Dim2D,
        0,
        0,
        0,
        1,
        spirv::ImageFormat::Unknown,
        None,
    );
    let ptr_image = b.type_pointer(None, spirv::StorageClass::UniformConstant, image_ty);
    let shadow = b.variable(ptr_image, None, spirv::StorageClass::UniformConstant, None);
    b.decorate(
        shadow,
        spirv::Decoration::DescriptorSet,
        vec![Operand::LiteralBit32(0)],
    );
    b.decorate(
        shadow,
        spirv::Decoration::Binding,
        vec![Operand::LiteralBit32(FETCH_BINDING)],
    );

    // gl_FragCoord input and color output.
    let ptr_in = b.type_pointer(None, spirv::StorageClass::Input, vec4);
    let frag_coord = b.variable(ptr_in, None, spirv::StorageClass::Input, None);
    b.decorate(
        frag_coord,
        spirv::Decoration::BuiltIn,
        vec![Operand::BuiltIn(spirv::BuiltIn::FragCoord)],
    );
    let ptr_out = b.type_pointer(None, spirv::StorageClass::Output, vec4);
    let out = b.variable(ptr_out, None, spirv::StorageClass::Output, None);
    b.decorate(
        out,
        spirv::Decoration::Location,
        vec![Operand::LiteralBit32(0)],
    );

    let fn_ty = b.type_function(void, vec![]);
    let main = b
        .begin_function(void, None, spirv::FunctionControl::empty(), fn_ty)
        .unwrap();
    b.entry_point(
        spirv::ExecutionModel::Fragment,
        main,
        "main",
        &[frag_coord, out, pc, shadow],
    );
    b.execution_mode(main, spirv::ExecutionMode::OriginUpperLeft, vec![]);
    b.begin_block(None).unwrap();

    let fc = b.load(vec4, None, frag_coord, None, vec![]).unwrap();
    let fx = b.composite_extract(float, None, fc, vec![0]).unwrap();
    let fy = b.composite_extract(float, None, fc, vec![1]).unwrap();

    // Fetch the shadow texel at this pixel.
    let ix = b.convert_f_to_s(int, None, fx).unwrap();
    let iy = b.convert_f_to_s(int, None, fy).unwrap();
    let coord = b.composite_construct(ivec2, None, vec![ix, iy]).unwrap();
    let img = b.load(image_ty, None, shadow, None, vec![]).unwrap();
    let bg = b
        .image_fetch(vec4, None, img, coord, None, std::iter::empty())
        .unwrap();

    // Push constants.
    let load_pc = |b: &mut Builder, member: u32| -> spirv::Word {
        let idx = b.constant_bit32(uint, member);
        let ptr = b.access_chain(ptr_pc_vec4, None, pc, vec![idx]).unwrap();
        b.load(vec4, None, ptr, None, vec![]).unwrap()
    };
    let card_color = load_pc(&mut b, 0);
    let geom = load_pc(&mut b, 1);
    let misc = load_pc(&mut b, 2);
    let cx = b.composite_extract(float, None, geom, vec![0]).unwrap();
    let cy = b.composite_extract(float, None, geom, vec![1]).unwrap();
    let hx = b.composite_extract(float, None, geom, vec![2]).unwrap();
    let hy = b.composite_extract(float, None, geom, vec![3]).unwrap();
    let radius = b.composite_extract(float, None, misc, vec![0]).unwrap();

    // Rounded-box SDF, mirroring rounded_card_sdf.
    let dx = b.f_sub(float, None, fx, cx).unwrap();
    let dy = b.f_sub(float, None, fy, cy).unwrap();
    let adx = ext1(&mut b, glsl, float, GLSL_FABS, dx);
    let ady = ext1(&mut b, glsl, float, GLSL_FABS, dy);
    let hx_r = b.f_sub(float, None, hx, radius).unwrap();
    let hy_r = b.f_sub(float, None, hy, radius).unwrap();
    let qx = b.f_sub(float, None, adx, hx_r).unwrap();
    let qy = b.f_sub(float, None, ady, hy_r).unwrap();
    let zero = b.constant_bit32(float, 0.0f32.to_bits());
    let ox = ext2(&mut b, glsl, float, GLSL_FMAX, qx, zero);
    let oy = ext2(&mut b, glsl, float, GLSL_FMAX, qy, zero);
    let ox2 = b.f_mul(float, None, ox, ox).unwrap();
    let oy2 = b.f_mul(float, None, oy, oy).unwrap();
    let sum = b.f_add(float, None, ox2, oy2).unwrap();
    let outside = ext1(&mut b, glsl, float, GLSL_SQRT, sum);
    let qmax = ext2(&mut b, glsl, float, GLSL_FMAX, qx, qy);
    let inside = ext2(&mut b, glsl, float, GLSL_FMIN, qmax, zero);
    let sdf0 = b.f_add(float, None, outside, inside).unwrap();
    let sdf = b.f_sub(float, None, sdf0, radius).unwrap();

    // coverage = clamp(0.5 - sdf, 0, 1)
    let half = b.constant_bit32(float, 0.5f32.to_bits());
    let one = b.constant_bit32(float, 1.0f32.to_bits());
    let raw = b.f_sub(float, None, half, sdf).unwrap();
    let coverage = ext3(&mut b, glsl, float, GLSL_FCLAMP, raw, zero, one);

    // a = coverage * card.a; out = card * a + bg * (1-a)
    // per channel, alpha = a + bg.a * (1-a).
    let card_a = b
        .composite_extract(float, None, card_color, vec![3])
        .unwrap();
    let a = b.f_mul(float, None, coverage, card_a).unwrap();
    let one_minus_a = b.f_sub(float, None, one, a).unwrap();
    let mut channels = Vec::new();
    for i in 0..3u32 {
        let c = b
            .composite_extract(float, None, card_color, vec![i])
            .unwrap();
        let g = b.composite_extract(float, None, bg, vec![i]).unwrap();
        let ct = b.f_mul(float, None, c, a).unwrap();
        let gt = b.f_mul(float, None, g, one_minus_a).unwrap();
        channels.push(b.f_add(float, None, ct, gt).unwrap());
    }
    let bg_a = b.composite_extract(float, None, bg, vec![3]).unwrap();
    let gt = b.f_mul(float, None, bg_a, one_minus_a).unwrap();
    channels.push(b.f_add(float, None, a, gt).unwrap());
    let result = b.composite_construct(vec4, None, channels).unwrap();
    b.store(out, result, None, vec![]).unwrap();
    b.ret().unwrap();
    b.end_function().unwrap();
    b.module().assemble()
}

// GLSL.std.450 instruction numbers used above.
const GLSL_FABS: u32 = 4;
const GLSL_FMIN: u32 = 37;
const GLSL_FMAX: u32 = 40;
const GLSL_FCLAMP: u32 = 43;
const GLSL_SQRT: u32 = 31;

fn ext1(
    b: &mut Builder,
    set: spirv::Word,
    ty: spirv::Word,
    inst: u32,
    x: spirv::Word,
) -> spirv::Word {
    b.ext_inst(ty, None, set, inst, vec![Operand::IdRef(x)])
        .unwrap()
}

fn ext2(
    b: &mut Builder,
    set: spirv::Word,
    ty: spirv::Word,
    inst: u32,
    x: spirv::Word,
    y: spirv::Word,
) -> spirv::Word {
    b.ext_inst(
        ty,
        None,
        set,
        inst,
        vec![Operand::IdRef(x), Operand::IdRef(y)],
    )
    .unwrap()
}

fn ext3(
    b: &mut Builder,
    set: spirv::Word,
    ty: spirv::Word,
    inst: u32,
    x: spirv::Word,
    y: spirv::Word,
    z: spirv::Word,
) -> spirv::Word {
    b.ext_inst(
        ty,
        None,
        set,
        inst,
        vec![Operand::IdRef(x), Operand::IdRef(y), Operand::IdRef(z)],
    )
    .unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gate_first_read_emits_later_reads_skip_under_rasterization_order() {
        let mut gate = InPlaceAttachmentReadGate::new(true);
        gate.begin_pass();
        assert!(gate.should_emit_barrier());
        assert!(!gate.should_emit_barrier());
        assert!(!gate.should_emit_barrier());
        gate.begin_pass();
        assert!(gate.should_emit_barrier());
        assert!(!gate.should_emit_barrier());
    }

    #[test]
    fn gate_interrupt_and_teardown_reset() {
        let mut gate = InPlaceAttachmentReadGate::new(true);
        gate.begin_pass();
        assert!(gate.should_emit_barrier());
        gate.interrupt();
        assert!(gate.should_emit_barrier());
        gate.teardown();
        assert!(gate.should_emit_barrier());
    }

    #[test]
    fn gate_without_rasterization_order_every_read_emits() {
        let mut gate = InPlaceAttachmentReadGate::new(false);
        gate.begin_pass();
        assert!(gate.should_emit_barrier());
        assert!(gate.should_emit_barrier());
    }

    #[test]
    fn plan_prefers_shadow_and_refuses_the_rest_typed() {
        let base = FetchRequest {
            attachment: 0,
            depth_stencil: false,
            split: false,
            target_can_be_sampled: true,
            format: FetchTargetFormat::Bgra8Unorm,
        };
        assert_eq!(plan_fetch(&base), Ok(FetchPlan::Shadow));
        assert_eq!(
            plan_fetch(&FetchRequest {
                target_can_be_sampled: false,
                ..base
            }),
            Err(FetchError::TargetNotSampleable {
                format: FetchTargetFormat::Bgra8Unorm
            })
        );
        assert_eq!(
            plan_fetch(&FetchRequest {
                split: true,
                ..base
            }),
            Err(FetchError::SplitFetchUnsupported)
        );
        assert_eq!(
            plan_fetch(&FetchRequest {
                depth_stencil: true,
                ..base
            }),
            Err(FetchError::DepthStencilFetchUnsupported)
        );
        assert_eq!(
            plan_fetch(&FetchRequest {
                attachment: 1,
                ..base
            }),
            Err(FetchError::AttachmentIndexUnsupported { index: 1 })
        );
    }

    #[test]
    fn half_float_round_trips() {
        for v in [
            0.0f32,
            1.0,
            0.5,
            0.25,
            2.5,
            100.0,
            65504.0,
            0.00006103515625,
        ] {
            let back = f16_to_f32(f32_to_f16(v));
            assert_eq!(back, v, "roundtrip {v}");
        }
        // 0.1 is not exact in half; check the known bits.
        assert_eq!(f32_to_f16(0.1), 0x2e66);
        assert_eq!(f32_to_f16(f32::INFINITY), 0x7c00);
        assert_eq!(f32_to_f16(-1.0), 0xbc00);
        assert!(f16_to_f32(f32_to_f16(f32::NAN)).is_nan());
        // Subnormal smallest positive half.
        assert_eq!(f32_to_f16(5.960_464_5e-8), 0x0001);
        assert_eq!(f16_to_f32(0x0001), 5.960_464_5e-8);
    }

    #[test]
    fn bgra8_roundtrip_is_exact_for_every_byte() {
        for v in 0..=255u8 {
            let f = v as f32 / 255.0;
            assert_eq!(quantize_unorm8(f), v);
        }
        let px = FetchTargetFormat::Bgra8Unorm.encode_pixel([1.0, 0.5, 0.0, 1.0]);
        assert_eq!(&px[..4], &[0, 128, 255, 255]); // BGRA order
    }

    #[test]
    fn zero_coverage_returns_background_exactly() {
        let card = RoundedCard {
            center: [32.0, 32.0],
            half_extents: [12.0, 9.0],
            corner_radius: 5.0,
            color: [0.9, 0.2, 0.3, 0.6],
        };
        let bg = [0.2f32, 0.4, 0.6, 1.0];
        assert_eq!(composite_card_pixel(bg, &card, 0.0), bg);
        // Corner pixel is far outside the card.
        assert_eq!(rounded_card_coverage(&card, [0.5, 0.5]), 0.0);
        // Center pixel is fully covered.
        assert_eq!(rounded_card_coverage(&card, [32.5, 32.5]), 1.0);
    }

    #[test]
    fn probe_shaders_validate() {
        let (vert, frag) = rounded_card_shaders();
        crate::spirv::validate_spirv(&vert).unwrap();
        crate::spirv::validate_spirv(&frag).unwrap();
        let (vert, frag) = solid_color_shaders();
        crate::spirv::validate_spirv(&vert).unwrap();
        crate::spirv::validate_spirv(&frag).unwrap();
    }
}
