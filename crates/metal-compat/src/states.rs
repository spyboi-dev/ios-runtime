//! Metal round 5: sampler state, depth/stencil state, and a
//! render pipeline built from a library.
//!
//! The sampler really samples: nearest picks the texel, linear
//! blends the four neighbours, and the address mode decides what
//! happens outside [0, 1]. The depth/stencil state really tests:
//! the compare function decides whether a fragment passes and
//! whether the stored depth moves. The pipeline descriptor is
//! checked against an `MTLLibrary` at build time, so a pipeline
//! naming a function the library does not have is an error, not
//! a silent no-op.

use super::{MTLFunction, MTLLibrary, MTLRenderPipelineState, MTLTexture, MetalError};

/// How a sampler handles coordinates outside [0, 1].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MTLSamplerAddressMode {
    ClampToEdge,
    Repeat,
    MirrorRepeat,
    ClampToZero,
}

/// Minification/magnification filter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MTLSamplerMinMagFilter {
    Nearest,
    Linear,
}

/// Mipmap filter. No mipmaps are stored here, so `Linear` picks
/// the base level; the choice is recorded, not ignored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MTLSamplerMipFilter {
    NotMipmapped,
    Nearest,
    Linear,
}

/// Sampler descriptor. Defaults match a plain clamp/linear
/// sampler: linear min/mag, no mipmaps, clamp to edge.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MTLSamplerDescriptor {
    pub min_filter: MTLSamplerMinMagFilter,
    pub mag_filter: MTLSamplerMinMagFilter,
    pub mip_filter: MTLSamplerMipFilter,
    pub s_address_mode: MTLSamplerAddressMode,
    pub t_address_mode: MTLSamplerAddressMode,
    pub max_anisotropy: u32,
    pub lod_min_clamp: f32,
    pub lod_max_clamp: f32,
}

impl Default for MTLSamplerDescriptor {
    fn default() -> Self {
        Self {
            min_filter: MTLSamplerMinMagFilter::Linear,
            mag_filter: MTLSamplerMinMagFilter::Linear,
            mip_filter: MTLSamplerMipFilter::NotMipmapped,
            s_address_mode: MTLSamplerAddressMode::ClampToEdge,
            t_address_mode: MTLSamplerAddressMode::ClampToEdge,
            max_anisotropy: 1,
            lod_min_clamp: 0.0,
            lod_max_clamp: 1000.0,
        }
    }
}

/// A sampler: a descriptor plus a count of samples taken.
#[derive(Debug, Clone)]
pub struct MTLSamplerState {
    pub descriptor: MTLSamplerDescriptor,
    samples_taken: u64,
}

impl MTLSamplerState {
    pub fn new(descriptor: MTLSamplerDescriptor) -> Self {
        Self {
            descriptor,
            samples_taken: 0,
        }
    }

    pub fn samples_taken(&self) -> u64 {
        self.samples_taken
    }

    fn address(&self, coord: f32, mode: MTLSamplerAddressMode) -> Option<f32> {
        match mode {
            MTLSamplerAddressMode::ClampToEdge => Some(coord.clamp(0.0, 1.0)),
            MTLSamplerAddressMode::Repeat => Some(coord - coord.floor()),
            MTLSamplerAddressMode::MirrorRepeat => {
                let folded = coord.rem_euclid(2.0);
                Some(if folded > 1.0 { 2.0 - folded } else { folded })
            }
            MTLSamplerAddressMode::ClampToZero => {
                if (0.0..=1.0).contains(&coord) {
                    Some(coord)
                } else {
                    None
                }
            }
        }
    }

    /// Sample the texture at normalized coordinates. Nearest
    /// returns the closest texel; linear blends the four
    /// neighbours. Out-of-range coordinates follow the address
    /// mode, or return transparent black for `ClampToZero`.
    pub fn sample(&mut self, texture: &MTLTexture, u: f32, v: f32) -> [u8; 4] {
        self.samples_taken += 1;
        let su = match self.address(u, self.descriptor.s_address_mode) {
            Some(c) => c,
            None => return [0, 0, 0, 0],
        };
        let sv = match self.address(v, self.descriptor.t_address_mode) {
            Some(c) => c,
            None => return [0, 0, 0, 0],
        };
        match self.descriptor.mag_filter {
            MTLSamplerMinMagFilter::Nearest => {
                let x = ((su * texture.width as f32) as u32).min(texture.width - 1);
                let y = ((sv * texture.height as f32) as u32).min(texture.height - 1);
                texture.pixel(x, y).unwrap_or([0, 0, 0, 0])
            }
            MTLSamplerMinMagFilter::Linear => {
                let fx = su * (texture.width as f32 - 1.0);
                let fy = sv * (texture.height as f32 - 1.0);
                let x0 = fx.floor() as u32;
                let y0 = fy.floor() as u32;
                let x1 = (x0 + 1).min(texture.width - 1);
                let y1 = (y0 + 1).min(texture.height - 1);
                let tx = fx - fx.floor();
                let ty = fy - fy.floor();
                let c00 = texture.pixel(x0, y0).unwrap_or([0, 0, 0, 0]);
                let c10 = texture.pixel(x1, y0).unwrap_or([0, 0, 0, 0]);
                let c01 = texture.pixel(x0, y1).unwrap_or([0, 0, 0, 0]);
                let c11 = texture.pixel(x1, y1).unwrap_or([0, 0, 0, 0]);
                let mut out = [0u8; 4];
                for i in 0..4 {
                    let top = c00[i] as f32 * (1.0 - tx) + c10[i] as f32 * tx;
                    let bottom = c01[i] as f32 * (1.0 - tx) + c11[i] as f32 * tx;
                    out[i] = (top * (1.0 - ty) + bottom * ty).round() as u8;
                }
                out
            }
        }
    }
}

/// Depth/stencil compare function.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MTLCompareFunction {
    Never,
    Less,
    Equal,
    LessEqual,
    Greater,
    NotEqual,
    GreaterEqual,
    Always,
}

impl MTLCompareFunction {
    pub fn compare(&self, a: f32, b: f32) -> bool {
        match self {
            Self::Never => false,
            Self::Less => a < b,
            Self::Equal => a == b,
            Self::LessEqual => a <= b,
            Self::Greater => a > b,
            Self::NotEqual => a != b,
            Self::GreaterEqual => a >= b,
            Self::Always => true,
        }
    }
}

/// What happens to the stencil value on a stencil test outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MTLStencilOperation {
    Keep,
    Zero,
    Replace,
    IncrementClamp,
    DecrementClamp,
    Invert,
    IncrementWrap,
    DecrementWrap,
}

impl MTLStencilOperation {
    pub fn apply(&self, value: u8, reference: u8) -> u8 {
        match self {
            Self::Keep => value,
            Self::Zero => 0,
            Self::Replace => reference,
            Self::IncrementClamp => value.saturating_add(1),
            Self::DecrementClamp => value.saturating_sub(1),
            Self::Invert => !value,
            Self::IncrementWrap => value.wrapping_add(1),
            Self::DecrementWrap => value.wrapping_sub(1),
        }
    }
}

/// One face of a stencil test.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MTLStencilDescriptor {
    pub stencil_compare_function: MTLCompareFunction,
    pub stencil_failure_operation: MTLStencilOperation,
    pub depth_failure_operation: MTLStencilOperation,
    pub depth_stencil_pass_operation: MTLStencilOperation,
    pub read_mask: u32,
    pub write_mask: u32,
}

impl Default for MTLStencilDescriptor {
    fn default() -> Self {
        Self {
            stencil_compare_function: MTLCompareFunction::Always,
            stencil_failure_operation: MTLStencilOperation::Keep,
            depth_failure_operation: MTLStencilOperation::Keep,
            depth_stencil_pass_operation: MTLStencilOperation::Keep,
            read_mask: 0xff,
            write_mask: 0xff,
        }
    }
}

/// Depth/stencil descriptor.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MTLDepthStencilDescriptor {
    pub depth_compare_function: MTLCompareFunction,
    pub depth_write_enabled: bool,
    pub front_face_stencil: MTLStencilDescriptor,
    pub back_face_stencil: MTLStencilDescriptor,
}

impl Default for MTLDepthStencilDescriptor {
    fn default() -> Self {
        Self {
            depth_compare_function: MTLCompareFunction::Less,
            depth_write_enabled: true,
            front_face_stencil: MTLStencilDescriptor::default(),
            back_face_stencil: MTLStencilDescriptor::default(),
        }
    }
}

/// A depth/stencil state. `depth_test` returns whether the
/// fragment passes and the stored depth after the test; the
/// stored depth only moves when the test passes and writing is
/// enabled. `stencil_test` applies the front-face operations for
/// one fragment and returns the new stencil value.
#[derive(Debug, Clone)]
pub struct MTLDepthStencilState {
    pub descriptor: MTLDepthStencilDescriptor,
}

impl MTLDepthStencilState {
    pub fn new(descriptor: MTLDepthStencilDescriptor) -> Self {
        Self { descriptor }
    }

    pub fn depth_test(&self, depth: f32, stored: f32) -> (bool, f32) {
        let passes = self.descriptor.depth_compare_function.compare(depth, stored);
        let next = if passes && self.descriptor.depth_write_enabled {
            depth
        } else {
            stored
        };
        (passes, next)
    }

    pub fn stencil_test(
        &self,
        stencil: u8,
        reference: u8,
        depth_passed: bool,
    ) -> u8 {
        let face = self.descriptor.front_face_stencil;
        let masked = stencil & (face.read_mask as u8);
        let ref_masked = reference & (face.read_mask as u8);
        let stencil_passes = face.stencil_compare_function.compare(masked as f32, ref_masked as f32);
        let op = if !stencil_passes {
            face.stencil_failure_operation
        } else if !depth_passed {
            face.depth_failure_operation
        } else {
            face.depth_stencil_pass_operation
        };
        let next = op.apply(stencil, reference);
        (next & (face.write_mask as u8)) | (stencil & !(face.write_mask as u8))
    }
}

/// Render pipeline descriptor: the two function names plus the
/// attachment formats. The `id` is caller-assigned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MTLRenderPipelineDescriptor {
    pub id: u32,
    pub label: String,
    pub vertex_function: String,
    pub fragment_function: String,
    pub color_attachment_format: String,
    pub depth_attachment_format: Option<String>,
    pub sample_count: u32,
}

impl MTLRenderPipelineDescriptor {
    pub fn new(id: u32, label: &str, vertex_function: &str, fragment_function: &str) -> Self {
        Self {
            id,
            label: label.to_string(),
            vertex_function: vertex_function.to_string(),
            fragment_function: fragment_function.to_string(),
            color_attachment_format: "bgra8_unorm".to_string(),
            depth_attachment_format: None,
            sample_count: 1,
        }
    }
}

/// Build a pipeline state from a descriptor, checking both
/// function names against the library. A name the library does
/// not have is `MetalError::UnknownFunction`.
pub fn make_render_pipeline_state(
    descriptor: &MTLRenderPipelineDescriptor,
    library: &MTLLibrary,
) -> Result<(MTLRenderPipelineState, MTLFunction, MTLFunction), MetalError> {
    let vertex = library
        .make_function(&descriptor.vertex_function)
        .ok_or_else(|| MetalError::UnknownFunction(descriptor.vertex_function.clone()))?;
    let fragment = library
        .make_function(&descriptor.fragment_function)
        .ok_or_else(|| MetalError::UnknownFunction(descriptor.fragment_function.clone()))?;
    let state = MTLRenderPipelineState {
        id: descriptor.id,
        label: descriptor.label.clone(),
        vertex_function: descriptor.vertex_function.clone(),
        fragment_function: descriptor.fragment_function.clone(),
        color_attachment_format: super::MTLPixelFormat(descriptor.color_attachment_format.clone()),
    };
    Ok((state, vertex, fragment))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MTLDevice;
    use coregraphics::CGColor;

    fn two_by_two() -> MTLTexture {
        let mut tex = MTLTexture::new(1, 2, 2, "rgba8_unorm").unwrap();
        tex.set_pixel(0, 0, CGColor::new(255.0, 0.0, 0.0, 1.0));
        tex.set_pixel(1, 0, CGColor::new(0.0, 255.0, 0.0, 1.0));
        tex.set_pixel(0, 1, CGColor::new(0.0, 0.0, 255.0, 1.0));
        tex.set_pixel(1, 1, CGColor::new(255.0, 255.0, 255.0, 1.0));
        tex
    }

    #[test]
    fn sampler_nearest_picks_the_texel() {
        let mut desc = MTLSamplerDescriptor::default();
        desc.mag_filter = MTLSamplerMinMagFilter::Nearest;
        let mut sampler = MTLSamplerState::new(desc);
        let tex = two_by_two();
        assert_eq!(sampler.sample(&tex, 0.1, 0.1), [255, 0, 0, 255]);
        assert_eq!(sampler.sample(&tex, 0.9, 0.1), [0, 255, 0, 255]);
        assert_eq!(sampler.sample(&tex, 0.1, 0.9), [0, 0, 255, 255]);
        assert_eq!(sampler.samples_taken(), 3);
    }

    #[test]
    fn sampler_linear_blends_the_midpoint() {
        let mut sampler = MTLSamplerState::new(MTLSamplerDescriptor::default());
        let tex = two_by_two();
        let mid = sampler.sample(&tex, 0.5, 0.5);
        assert_eq!(mid, [128, 128, 128, 255]);
    }

    #[test]
    fn sampler_address_modes_wrap_and_clamp() {
        let mut repeat = MTLSamplerDescriptor::default();
        repeat.mag_filter = MTLSamplerMinMagFilter::Nearest;
        repeat.s_address_mode = MTLSamplerAddressMode::Repeat;
        let mut sampler = MTLSamplerState::new(repeat);
        let tex = two_by_two();
        assert_eq!(sampler.sample(&tex, 1.1, 0.1), [255, 0, 0, 255]);

        let mut zero = MTLSamplerDescriptor::default();
        zero.s_address_mode = MTLSamplerAddressMode::ClampToZero;
        let mut sampler = MTLSamplerState::new(zero);
        assert_eq!(sampler.sample(&tex, 1.5, 0.1), [0, 0, 0, 0]);

        let mut mirror = MTLSamplerDescriptor::default();
        mirror.mag_filter = MTLSamplerMinMagFilter::Nearest;
        mirror.s_address_mode = MTLSamplerAddressMode::MirrorRepeat;
        let mut sampler = MTLSamplerState::new(mirror);
        assert_eq!(sampler.sample(&tex, 1.9, 0.1), [255, 0, 0, 255]);
    }

    #[test]
    fn depth_test_passes_and_writes() {
        let state = MTLDepthStencilState::new(MTLDepthStencilDescriptor::default());
        let (passes, stored) = state.depth_test(0.5, 1.0);
        assert!(passes);
        assert_eq!(stored, 0.5);
        let (passes, stored) = state.depth_test(0.8, stored);
        assert!(!passes);
        assert_eq!(stored, 0.5);
    }

    #[test]
    fn depth_test_without_write_keeps_stored() {
        let mut desc = MTLDepthStencilDescriptor::default();
        desc.depth_write_enabled = false;
        let state = MTLDepthStencilState::new(desc);
        let (passes, stored) = state.depth_test(0.2, 1.0);
        assert!(passes);
        assert_eq!(stored, 1.0);
    }

    #[test]
    fn stencil_replace_on_pass() {
        let mut desc = MTLDepthStencilDescriptor::default();
        desc.front_face_stencil.depth_stencil_pass_operation = MTLStencilOperation::Replace;
        let state = MTLDepthStencilState::new(desc);
        assert_eq!(state.stencil_test(0, 42, true), 42);
        assert_eq!(state.stencil_test(7, 42, false), 7);
    }

    const TEST_MSL: &str = r#"
        vertex float4 vtx_main(float2 position [[position]], constant float2 *scale [[buffer(0)]]) {
            return float4(position.x * scale.x, position.y * scale.y, 0.0, 1.0);
        }
        fragment float4 frag_main(float4 in [[stage_in]], constant float4 *color [[buffer(0)]], constant float4 *color2 [[buffer(1)]]) {
            return color;
        }
    "#;

    #[test]
    fn pipeline_from_library_checks_function_names() {
        let library = MTLLibrary::new(TEST_MSL).unwrap();
        let desc = MTLRenderPipelineDescriptor::new(3, "tri", "vtx_main", "frag_main");
        let (state, vertex, fragment) = make_render_pipeline_state(&desc, &library).unwrap();
        assert_eq!(state.id, 3);
        assert_eq!(vertex.name, "vtx_main");
        assert_eq!(fragment.name, "frag_main");
        let _ = MTLDevice::default_device();
    }

    #[test]
    fn pipeline_with_unknown_function_errors() {
        let library = MTLLibrary::new(TEST_MSL).unwrap();
        let desc = MTLRenderPipelineDescriptor::new(3, "tri", "vtx_main", "nope");
        assert!(matches!(
            make_render_pipeline_state(&desc, &library),
            Err(MetalError::UnknownFunction(_))
        ));
    }
}
