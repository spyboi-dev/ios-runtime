//! `RGB8_420_2P` render targets (oracle: iDroid 58ff9e2
//! #838, semantics only; own code).
//!
//! Metal pixel format 540 over a `420f` IOSurface: plane 0
//! is full-resolution R8Unorm luma, plane 1 is
//! half-resolution RG8Unorm chroma (ceil in both axes, so
//! a 15x9 frame carries an 8x5 chroma plane). Camera,
//! CoreImage, and video-export paths render into it.
//!
//! Like `RGB8_444_2P` (see `rgb8444`, whose usage / load /
//! store types this module reuses), there is no direct
//! renderable form here: a texture created with
//! [`TextureUsage::RENDER_TARGET`] renders through a lazy
//! private RGBA32Float backing target.
//!
//! - Before a loading pass the backing is loaded from the
//!   two planes: G is the luma texel, (B, R) is the chroma
//!   as Metal samples it at that texel — the four nearest
//!   chroma texels weighted 9/3/3/1 (bilinear at a quarter
//!   -texel offset from the nearest chroma center, toward
//!   the neighbor on the texel's side of its 2x2 block;
//!   neighbors clamp at the plane edge), alpha is 1.
//! - At pass end `StoreAction::Store` writes the backing
//!   back: luma per texel from G, and each chroma texel as
//!   the mean of its 2x2 backing texels' (B, R). Odd edges
//!   average the texels that exist (one or two), which is
//!   the same value edge replication would give.
//! - A partial-area pass loads first, whatever its load
//!   action: a chroma texel straddling the region edge
//!   averages backing texels outside the region, and those
//!   must hold the planes' own texels, not clear color or
//!   stale contents. Store then writes luma only inside
//!   the region and only the chroma texels whose 2x2 block
//!   intersects it.
//! - Shader-write-only textures do not become render
//!   targets, direct shader writes into the planes are
//!   refused, and a converted-format view (any view format
//!   other than `RGB8_420_2P` itself) cannot be a render
//!   target. All three refuse typed and allocate nothing.
//! - Textures without `RENDER_TARGET` usage stay read-only:
//!   sampling reads the planes directly (with the same
//!   9/3/3/1 chroma weights) and no backing ever exists.
//!
//! Conversions run on the CPU reference executor here; the
//! backing is a host-model float buffer, not a Vulkan color
//! attachment, and no SPIR-V conversion dispatch exists for
//! this format yet (unlike `rgb8444`).

use super::rgb8444::{
    f32_to_unorm, unorm_to_f32, ConversionStats, LoadAction, StoreAction, TextureUsage,
};
use super::textures::{BiplanarFormat, MTLRegion, MTLStorageMode, TextureError};
use std::fmt;

/// Metal `MTLPixelFormat` raw value of `RGB8_420_2P`.
pub const RGB8_420_2P_METAL_FORMAT: u32 = 540;

/// Typed failures of the RGB8_420_2P render-target path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TwoPlaneError {
    /// A render pass was requested on a texture created
    /// without `RENDER_TARGET` usage.
    RenderTargetUsageMissing,
    /// The texture carries `SHADER_WRITE` but not
    /// `RENDER_TARGET`: shader-write-only does not make a
    /// two-plane texture renderable.
    ShaderWriteOnlyRenderTarget,
    /// A direct shader write into the two planes. The
    /// backing materializes only for a render pass; there
    /// is no shader-write path into the planes.
    ShaderWriteRefused,
    /// A converted-format view was used as a render target.
    /// Only the native `RGB8_420_2P` format renders through
    /// the backing; a view in another format refuses.
    ConvertedFormatRenderTarget { view_format: String },
    /// The planes were read from inside a render pass,
    /// where the backing target — not the planes — is
    /// current.
    InPassPlaneRead { plane: usize },
    /// A plane write/read region fell outside the texture.
    Region(TextureError),
    /// A plane byte slice did not match the plane size.
    PlaneSizeMismatch {
        plane: usize,
        provided: usize,
        needed: usize,
    },
}

impl fmt::Display for TwoPlaneError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RenderTargetUsageMissing => write!(
                f,
                "render pass refused: RGB8_420_2P texture was created without RENDER_TARGET usage"
            ),
            Self::ShaderWriteOnlyRenderTarget => write!(
                f,
                "render pass refused: RGB8_420_2P texture is shader-write-only; SHADER_WRITE without RENDER_TARGET does not make it a render target"
            ),
            Self::ShaderWriteRefused => write!(
                f,
                "shader write refused: RGB8_420_2P planes have no shader-write path; the RGBA32F backing exists only inside a render pass"
            ),
            Self::ConvertedFormatRenderTarget { view_format } => write!(
                f,
                "render pass refused: converted-format view {view_format} of an RGB8_420_2P texture cannot be a render target"
            ),
            Self::InPassPlaneRead { plane } => write!(
                f,
                "in-pass read of RGB8_420_2P plane {plane} refused: the RGBA32F backing target holds the pass contents, the planes are not current"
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
        }
    }
}

impl std::error::Error for TwoPlaneError {}

impl From<TextureError> for TwoPlaneError {
    fn from(e: TextureError) -> Self {
        Self::Region(e)
    }
}

/// The backing plan for one renderable `RGB8_420_2P`
/// texture: a private RGBA32Float target at luma
/// resolution, loaded from the planes before a loading (or
/// partial-area) pass and stored back at pass end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TwoPlaneBackingPlan {
    pub format: BiplanarFormat,
    /// Metal raw value of the source format (540).
    pub metal_format_value: u32,
    /// IOSurface FourCC under the planes (`420f`).
    pub iosurface_fourcc: &'static str,
    pub backing_format: &'static str,
    pub backing_storage_mode: MTLStorageMode,
    pub width: u32,
    pub height: u32,
    pub chroma_width: u32,
    pub chroma_height: u32,
}

/// Decide whether a texture may render through the backing,
/// and describe that backing. Refuses typed — allocating
/// nothing — for converted-format views and for textures
/// without `RENDER_TARGET` usage (shader-write-only called
/// out separately).
pub fn two_plane_backing_plan(
    width: u32,
    height: u32,
    usage: TextureUsage,
    view_format: Option<&str>,
) -> Result<TwoPlaneBackingPlan, TwoPlaneError> {
    if width == 0 || height == 0 {
        return Err(TextureError::InvalidSize { width, height }.into());
    }
    if let Some(view) = view_format {
        if view != BiplanarFormat::Rgb8420.name() {
            return Err(TwoPlaneError::ConvertedFormatRenderTarget {
                view_format: view.to_string(),
            });
        }
    }
    if !usage.contains(TextureUsage::RENDER_TARGET) {
        if usage.contains(TextureUsage::SHADER_WRITE) {
            return Err(TwoPlaneError::ShaderWriteOnlyRenderTarget);
        }
        return Err(TwoPlaneError::RenderTargetUsageMissing);
    }
    Ok(TwoPlaneBackingPlan {
        format: BiplanarFormat::Rgb8420,
        metal_format_value: RGB8_420_2P_METAL_FORMAT,
        iosurface_fourcc: "420f",
        backing_format: "RGBA32Float",
        backing_storage_mode: MTLStorageMode::Private,
        width,
        height,
        chroma_width: width.div_ceil(2),
        chroma_height: height.div_ceil(2),
    })
}

/// The four chroma texels Metal's sampling reads for luma
/// texel `(x, y)`, with weights 9/3/3/1 over 16: nearest,
/// horizontal neighbor, vertical neighbor, diagonal. The
/// neighbor on each axis is the one on the texel's side of
/// its 2x2 block (left/top texels reach back, right/bottom
/// texels reach forward), clamped to the chroma plane.
pub fn chroma_sample_texels(
    x: u32,
    y: u32,
    chroma_width: u32,
    chroma_height: u32,
) -> [(u32, u32, u32); 4] {
    let cx = x / 2;
    let cy = y / 2;
    let hx = if x % 2 == 0 {
        cx.saturating_sub(1)
    } else {
        (cx + 1).min(chroma_width - 1)
    };
    let vy = if y % 2 == 0 {
        cy.saturating_sub(1)
    } else {
        (cy + 1).min(chroma_height - 1)
    };
    [(cx, cy, 9), (hx, cy, 3), (cx, vy, 3), (hx, vy, 1)]
}

/// CPU reference Load conversion: planes -> RGBA32F pixels.
/// G is the luma texel; (B, R) is the 9/3/3/1-weighted
/// chroma sample; alpha is 1. The weighted byte sum divides
/// by 16*255 in one step.
pub fn planes420_to_rgba32f(width: u32, height: u32, luma: &[u8], chroma: &[u8]) -> Vec<[f32; 4]> {
    let chroma_width = width.div_ceil(2);
    let chroma_height = height.div_ceil(2);
    let mut out = Vec::with_capacity((width * height) as usize);
    for y in 0..height {
        for x in 0..width {
            let texels = chroma_sample_texels(x, y, chroma_width, chroma_height);
            let mut sums = [0u32; 2];
            for (cx, cy, weight) in texels {
                let j = (cy * chroma_width + cx) as usize;
                sums[0] += weight * chroma[2 * j] as u32;
                sums[1] += weight * chroma[2 * j + 1] as u32;
            }
            out.push([
                sums[1] as f32 / (16.0 * 255.0),
                unorm_to_f32(luma[(y * width + x) as usize]),
                sums[0] as f32 / (16.0 * 255.0),
                1.0,
            ]);
        }
    }
    out
}

/// CPU reference Store conversion: RGBA32F pixels -> planes.
/// Luma is G per texel; each chroma texel is the mean of
/// its 2x2 backing texels' (B, R) — at odd edges, the mean
/// of the one or two texels that exist. Channels clamp to
/// [0, 1] and round to nearest UNORM byte.
pub fn rgba32f_to_planes420(width: u32, height: u32, pixels: &[[f32; 4]]) -> (Vec<u8>, Vec<u8>) {
    let mut luma = Vec::with_capacity(pixels.len());
    for px in pixels {
        luma.push(f32_to_unorm(px[1]));
    }
    let chroma_width = width.div_ceil(2);
    let chroma_height = height.div_ceil(2);
    let mut chroma = Vec::with_capacity((chroma_width * chroma_height * 2) as usize);
    for cy in 0..chroma_height {
        for cx in 0..chroma_width {
            let mut sums = [0.0f32; 2];
            let mut count = 0.0f32;
            for y in (2 * cy)..(2 * cy + 2).min(height) {
                for x in (2 * cx)..(2 * cx + 2).min(width) {
                    let px = pixels[(y * width + x) as usize];
                    sums[0] += px[2];
                    sums[1] += px[0];
                    count += 1.0;
                }
            }
            chroma.push(f32_to_unorm(sums[0] / count));
            chroma.push(f32_to_unorm(sums[1] / count));
        }
    }
    (luma, chroma)
}

/// Counters proving which conversions ran, on top of the
/// shared [`ConversionStats`] shape.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct TwoPlaneStats {
    pub conversions: ConversionStats,
    /// Partial-area passes that loaded the planes first
    /// despite a Clear/DontCare load action.
    pub partial_load_first: u64,
    /// Chroma texels written by Store, cumulative.
    pub chroma_texels_stored: u64,
}

/// An `RGB8_420_2P` texture: full-resolution luma and
/// half-resolution chroma planes, plus a lazy private
/// RGBA32Float backing target that exists only once a
/// render pass needs it.
#[derive(Debug)]
pub struct Rgb8420Texture {
    pub width: u32,
    pub height: u32,
    pub usage: TextureUsage,
    luma: Vec<u8>,
    chroma: Vec<u8>,
    backing: Option<Vec<[f32; 4]>>,
    plan: Option<TwoPlaneBackingPlan>,
    seq: u64,
    plan_alloc_seq: Option<u64>,
    first_mark_seq: Option<u64>,
    pub stats: TwoPlaneStats,
}

impl Rgb8420Texture {
    pub fn new(width: u32, height: u32, usage: TextureUsage) -> Result<Self, TwoPlaneError> {
        if width == 0 || height == 0 {
            return Err(TextureError::InvalidSize { width, height }.into());
        }
        let chroma_texels = (width.div_ceil(2) * height.div_ceil(2)) as usize;
        Ok(Self {
            width,
            height,
            usage,
            luma: vec![0; (width * height) as usize],
            chroma: vec![0; chroma_texels * 2],
            backing: None,
            plan: None,
            seq: 0,
            plan_alloc_seq: None,
            first_mark_seq: None,
            stats: TwoPlaneStats::default(),
        })
    }

    pub fn format(&self) -> BiplanarFormat {
        BiplanarFormat::Rgb8420
    }

    pub fn chroma_width(&self) -> u32 {
        self.width.div_ceil(2)
    }

    pub fn chroma_height(&self) -> u32 {
        self.height.div_ceil(2)
    }

    /// Whether the lazy backing target has been allocated.
    pub fn has_backing(&self) -> bool {
        self.backing.is_some()
    }

    /// The backing plan, once a render pass allocated it.
    pub fn backing_plan(&self) -> Option<&TwoPlaneBackingPlan> {
        self.plan.as_ref()
    }

    /// Sequence stamp of backing-plan allocation vs the
    /// first pass state mark: allocation precedes the mark.
    pub fn plan_alloc_seq(&self) -> Option<u64> {
        self.plan_alloc_seq
    }

    pub fn first_mark_seq(&self) -> Option<u64> {
        self.first_mark_seq
    }

    /// Upload plane bytes (the decode/CPU write path).
    pub fn write_plane(&mut self, plane: usize, bytes: &[u8]) -> Result<(), TwoPlaneError> {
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
            return Err(TwoPlaneError::PlaneSizeMismatch {
                plane,
                provided: bytes.len(),
                needed: target.len(),
            });
        }
        target.copy_from_slice(bytes);
        Ok(())
    }

    /// Read plane bytes outside a pass. Never triggers a
    /// conversion: the planes are current whenever no pass
    /// is open.
    pub fn read_plane(&self, plane: usize) -> Result<&[u8], TwoPlaneError> {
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

    /// Sample one pixel as RGBA32F straight from the planes,
    /// with the 9/3/3/1 chroma weights. Read-only textures
    /// take this path and run no conversion.
    pub fn sample_pixel(&self, x: u32, y: u32) -> Result<[f32; 4], TwoPlaneError> {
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
        let texels = chroma_sample_texels(x, y, self.chroma_width(), self.chroma_height());
        let mut sums = [0u32; 2];
        for (cx, cy, weight) in texels {
            let j = (cy * self.chroma_width() + cx) as usize;
            sums[0] += weight * self.chroma[2 * j] as u32;
            sums[1] += weight * self.chroma[2 * j + 1] as u32;
        }
        Ok([
            sums[1] as f32 / (16.0 * 255.0),
            unorm_to_f32(self.luma[(y * self.width + x) as usize]),
            sums[0] as f32 / (16.0 * 255.0),
            1.0,
        ])
    }

    /// Direct shader write into the planes: refused typed.
    /// Rendering goes through the backing in a render pass;
    /// there is no shader-write path into two-plane texels.
    pub fn shader_write_pixel(
        &mut self,
        _x: u32,
        _y: u32,
        _color: [f32; 4],
    ) -> Result<(), TwoPlaneError> {
        Err(TwoPlaneError::ShaderWriteRefused)
    }

    /// Begin a render pass in the native format.
    pub fn begin_pass(
        &mut self,
        load_action: LoadAction,
        clear_color: [f32; 4],
        region: MTLRegion,
    ) -> Result<Rgb8420Pass<'_>, TwoPlaneError> {
        self.begin_pass_as(None, load_action, clear_color, region)
    }

    /// Begin a render pass through a view format. A
    /// converted-format view (anything but `RGB8_420_2P`
    /// itself) refuses typed; so does a texture without
    /// `RENDER_TARGET` usage, shader-write-only included.
    /// Refusals allocate nothing.
    ///
    /// The backing plan and target allocate before the pass
    /// state mark. A loading pass loads the planes into the
    /// backing first; a partial-area pass loads first
    /// whatever its load action, so chroma texels straddling
    /// the region edge average the planes' own texels
    /// outside the region. `Clear` then fills the region.
    pub fn begin_pass_as(
        &mut self,
        view_format: Option<&str>,
        load_action: LoadAction,
        clear_color: [f32; 4],
        region: MTLRegion,
    ) -> Result<Rgb8420Pass<'_>, TwoPlaneError> {
        let plan = two_plane_backing_plan(self.width, self.height, self.usage, view_format)?;
        region.check_inside_pub(self.width, self.height)?;
        // Allocate plan and backing before any state mark.
        self.seq += 1;
        if self.plan.is_none() {
            self.plan = Some(plan);
            self.plan_alloc_seq = Some(self.seq);
        }
        if self.backing.is_none() {
            self.backing = Some(vec![[0.0; 4]; (self.width * self.height) as usize]);
        }
        self.seq += 1;
        if self.first_mark_seq.is_none() {
            self.first_mark_seq = Some(self.seq);
        }
        let partial = region != MTLRegion::full(self.width, self.height);
        if load_action == LoadAction::Load || partial {
            let pixels = planes420_to_rgba32f(self.width, self.height, &self.luma, &self.chroma);
            if let Some(backing) = self.backing.as_mut() {
                backing.copy_from_slice(&pixels);
            }
            self.stats.conversions.load_conversions += 1;
            self.stats.conversions.load_pixels += (self.width * self.height) as u64;
            if partial && load_action != LoadAction::Load {
                self.stats.partial_load_first += 1;
            }
        }
        if load_action == LoadAction::Clear {
            let width = self.width;
            if let Some(backing) = self.backing.as_mut() {
                for y in region.y..region.y + region.height {
                    for x in region.x..region.x + region.width {
                        backing[(y * width + x) as usize] = clear_color;
                    }
                }
            }
        }
        Ok(Rgb8420Pass {
            texture: self,
            region,
        })
    }
}

/// One open render pass over the backing target.
pub struct Rgb8420Pass<'a> {
    texture: &'a mut Rgb8420Texture,
    region: MTLRegion,
}

impl fmt::Debug for Rgb8420Pass<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Rgb8420Pass")
            .field("region", &self.region)
            .finish_non_exhaustive()
    }
}

impl Rgb8420Pass<'_> {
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

    /// Read one backing pixel (the rendered contents, not
    /// the planes).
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
    /// renders into the backing target.
    pub fn read_plane(&self, plane: usize) -> Result<&[u8], TwoPlaneError> {
        Err(TwoPlaneError::InPassPlaneRead { plane })
    }

    /// End the pass. `StoreAction::Store` writes the backing
    /// back over the render region: luma inside the region
    /// only, and the chroma texels whose 2x2 block
    /// intersects the region (their out-of-region texels
    /// hold the planes' own values from the load-first).
    /// Planes outside keep their pre-pass bytes.
    pub fn end_pass(self, store_action: StoreAction) -> Result<(), TwoPlaneError> {
        if store_action == StoreAction::DontCare {
            return Ok(());
        }
        let texture = self.texture;
        let region = self.region;
        let backing = texture.backing.as_deref().unwrap_or(&[]);
        let (luma, chroma) = rgba32f_to_planes420(texture.width, texture.height, backing);
        for y in region.y..region.y + region.height {
            for x in region.x..region.x + region.width {
                let i = (y * texture.width + x) as usize;
                texture.luma[i] = luma[i];
            }
        }
        let cx0 = region.x / 2;
        let cx1 = (region.x + region.width - 1) / 2;
        let cy0 = region.y / 2;
        let cy1 = (region.y + region.height - 1) / 2;
        let chroma_width = texture.chroma_width();
        let mut stored = 0u64;
        for cy in cy0..=cy1 {
            for cx in cx0..=cx1 {
                let j = (cy * chroma_width + cx) as usize;
                texture.chroma[2 * j] = chroma[2 * j];
                texture.chroma[2 * j + 1] = chroma[2 * j + 1];
                stored += 1;
            }
        }
        texture.stats.conversions.store_conversions += 1;
        texture.stats.conversions.store_pixels += (region.width * region.height) as u64;
        texture.stats.chroma_texels_stored += stored;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // 15x9 frame, 8x5 chroma. Expected bytes below were
    // computed independently of this module (weighted sums
    // and 2x2 means by hand-checked arithmetic).
    fn pattern_planes() -> (Vec<u8>, Vec<u8>) {
        let luma: Vec<u8> = (0..135).map(|i| ((i * 37 + 11) % 256) as u8).collect();
        let mut chroma = Vec::with_capacity(80);
        for j in 0..40 {
            chroma.push(((j * 91 + 7) % 256) as u8);
            chroma.push(((j * 53 + 200) % 256) as u8);
        }
        (luma, chroma)
    }

    fn renderable() -> Rgb8420Texture {
        let (luma, chroma) = pattern_planes();
        let mut tex = Rgb8420Texture::new(
            15,
            9,
            TextureUsage::SHADER_READ | TextureUsage::RENDER_TARGET,
        )
        .unwrap();
        tex.write_plane(0, &luma).unwrap();
        tex.write_plane(1, &chroma).unwrap();
        tex
    }

    #[test]
    fn chroma_weights_are_9_3_3_1_with_edge_clamp() {
        // Interior left/top texel reaches back.
        assert_eq!(
            chroma_sample_texels(2, 2, 8, 5),
            [(1, 1, 9), (0, 1, 3), (1, 0, 3), (0, 0, 1)]
        );
        // Interior right/bottom texel reaches forward.
        assert_eq!(
            chroma_sample_texels(3, 3, 8, 5),
            [(1, 1, 9), (2, 1, 3), (1, 2, 3), (2, 2, 1)]
        );
        // Origin corner clamps: every tap is the corner
        // texel. The odd far corner (14,8) is a left/top
        // texel of its block, so it reaches back instead.
        assert_eq!(
            chroma_sample_texels(0, 0, 8, 5),
            [(0, 0, 9), (0, 0, 3), (0, 0, 3), (0, 0, 1)]
        );
        assert_eq!(
            chroma_sample_texels(14, 8, 8, 5),
            [(7, 4, 9), (6, 4, 3), (7, 3, 3), (6, 3, 1)]
        );
        // Right edge, even row: reaches back on both axes.
        assert_eq!(
            chroma_sample_texels(14, 4, 8, 5),
            [(7, 2, 9), (6, 2, 3), (7, 1, 3), (6, 1, 1)]
        );
        // Forward reach past the last chroma texel clamps
        // (even width: x=15 is a right texel of block 7).
        assert_eq!(
            chroma_sample_texels(15, 9, 8, 5),
            [(7, 4, 9), (7, 4, 3), (7, 4, 3), (7, 4, 1)]
        );
    }

    #[test]
    fn load_store_round_trip_exact_bytes_15x9() {
        let (luma, chroma) = pattern_planes();
        // Load: exact backing pixels. (0,0) reads chroma
        // texel (0,0)=(7,200) at full weight; (14,8) mixes
        // (7,4),(6,4),(7,3),(6,3) at 9/3/3/1 for
        // B=2676/4080, R=2876/4080; (2,2) mixes texels
        // (1,1),(0,1),(1,0),(0,0) at 9/3/3/1.
        let pixels = planes420_to_rgba32f(15, 9, &luma, &chroma);
        assert_eq!(pixels[0], [200.0 / 255.0, 11.0 / 255.0, 7.0 / 255.0, 1.0]);
        assert_eq!(
            pixels[8 * 15 + 14],
            [2876.0 / 4080.0, 105.0 / 255.0, 2676.0 / 4080.0, 1.0]
        );
        // (2,2): B=(9*58+3*223+3*98+7)/4080=1492/4080,
        // R=(9*165+3*112+3*253+200)/4080=2780/4080, G=171/255.
        assert_eq!(
            pixels[2 * 15 + 2],
            [2780.0 / 4080.0, 171.0 / 255.0, 1492.0 / 4080.0, 1.0]
        );

        let mut tex = renderable();
        let pass = tex
            .begin_pass(LoadAction::Load, [0.0; 4], MTLRegion::full(15, 9))
            .unwrap();
        let err = pass.read_plane(1).unwrap_err();
        assert_eq!(err, TwoPlaneError::InPassPlaneRead { plane: 1 });
        pass.end_pass(StoreAction::Store).unwrap();
        // Luma round-trips byte-identical; chroma is the
        // 2x2 mean of the 9/3/3/1 samples, exact bytes:
        assert_eq!(tex.read_plane(0).unwrap(), &luma[..]);
        let want_chroma: [u8; 80] = [
            41, 196, 97, 214, 156, 95, 75, 96, 114, 145, 169, 170, 68, 55, 104, 67, 174, 119, 86,
            161, 145, 166, 184, 71, 103, 96, 138, 121, 57, 146, 77, 182, 166, 63, 74, 105, 113,
            130, 172, 155, 91, 180, 126, 89, 161, 114, 85, 134, 150, 167, 178, 189, 97, 94, 156,
            99, 195, 144, 114, 173, 149, 198, 77, 118, 124, 133, 172, 171, 71, 152, 130, 53, 189,
            82, 88, 135, 139, 180, 167, 180,
        ];
        assert_eq!(tex.read_plane(1).unwrap(), &want_chroma[..]);
        assert_eq!(tex.stats.conversions.load_conversions, 1);
        assert_eq!(tex.stats.conversions.load_pixels, 135);
        assert_eq!(tex.stats.conversions.store_conversions, 1);
        assert_eq!(tex.stats.chroma_texels_stored, 40);
        assert_eq!(tex.stats.partial_load_first, 0);
        // Plan precedes the first state mark; plan shape:
        let plan = tex.backing_plan().unwrap();
        assert_eq!(plan.metal_format_value, 540);
        assert_eq!(plan.iosurface_fourcc, "420f");
        assert_eq!(plan.backing_format, "RGBA32Float");
        assert_eq!(plan.backing_storage_mode, MTLStorageMode::Private);
        assert_eq!((plan.chroma_width, plan.chroma_height), (8, 5));
        assert!(tex.plan_alloc_seq().unwrap() < tex.first_mark_seq().unwrap());
        println!(
            "TWOPLANE_PROBE size=15x9 chroma=8x5 luma_roundtrip=identical chroma_texels_stored=40 load_pixels=135"
        );
    }

    #[test]
    fn partial_area_clear_loads_first_exact_edge_chroma() {
        let (luma, chroma) = pattern_planes();
        let mut tex = renderable();
        // Region x=3..7, y=2..5. Chroma texels cx=1..3,
        // cy=1..2 intersect it; cx=1 straddles the left
        // edge (block x=2,3), so its mean must include the
        // loaded plane texels at x=2, not clear color.
        let region = MTLRegion::new(3, 2, 5, 4);
        let pass = tex
            .begin_pass(LoadAction::Clear, [0.2, 0.6, 0.4, 1.0], region)
            .unwrap();
        // Outside-region backing holds loaded plane texels.
        let loaded = planes420_to_rgba32f(15, 9, &luma, &chroma);
        assert_eq!(pass.read_backing_pixel(2, 2).unwrap(), loaded[2 * 15 + 2]);
        assert_eq!(pass.read_backing_pixel(3, 2).unwrap(), [0.2, 0.6, 0.4, 1.0]);
        pass.end_pass(StoreAction::Store).unwrap();
        // Load ran despite Clear; exactly the intersecting
        // chroma texels stored.
        assert_eq!(tex.stats.conversions.load_conversions, 1);
        assert_eq!(tex.stats.partial_load_first, 1);
        assert_eq!(tex.stats.chroma_texels_stored, 6);
        // Luma: region rows cleared to G byte 153, outside
        // untouched.
        let luma_now = tex.read_plane(0).unwrap();
        assert_eq!(
            &luma_now[2 * 15..3 * 15],
            &[97, 134, 171, 153, 153, 153, 153, 153, 137, 174, 211, 248, 29, 66, 103]
        );
        assert_eq!(&luma_now[0..15], &luma[0..15]);
        assert_eq!(&luma_now[6 * 15..], &luma[6 * 15..]);
        // Chroma exact bytes: edge texels (1,1)=(97,101),
        // (1,2)=(93,73) mix loaded x=2 texels with clear;
        // interior texels are pure clear (102,51); every
        // other texel keeps its plane bytes.
        let want_chroma: [u8; 80] = [
            7, 200, 98, 253, 189, 50, 24, 103, 115, 156, 206, 209, 41, 6, 132, 59, 223, 112, 97,
            101, 102, 51, 102, 51, 75, 68, 166, 121, 1, 174, 92, 227, 183, 24, 93, 73, 102, 51,
            102, 51, 35, 236, 126, 33, 217, 86, 52, 139, 143, 192, 234, 245, 69, 42, 160, 95, 251,
            148, 86, 201, 177, 254, 12, 51, 103, 104, 194, 157, 29, 210, 120, 7, 211, 60, 46, 113,
            137, 166, 228, 219,
        ];
        assert_eq!(tex.read_plane(1).unwrap(), &want_chroma[..]);
        assert_ne!(&chroma[..], &want_chroma[..]);
    }

    #[test]
    fn full_clear_store_and_odd_edge_mean_exact() {
        let mut tex = renderable();
        // Full-area Clear loads nothing; Store writes clear
        // bytes everywhere, odd-edge chroma included (mean
        // of the texels that exist).
        let pass = tex
            .begin_pass(
                LoadAction::Clear,
                [1.2, 0.5, 0.25, 1.0],
                MTLRegion::full(15, 9),
            )
            .unwrap();
        pass.end_pass(StoreAction::Store).unwrap();
        assert_eq!(tex.stats.conversions.load_conversions, 0);
        assert!(tex.read_plane(0).unwrap().iter().all(|&v| v == 128));
        assert!(tex.read_plane(1).unwrap().chunks(2).all(|c| c == [64, 255]));

        // Odd corner: chroma texel (7,4) covers only luma
        // texel (14,8); its mean is that texel alone.
        let mut tex = renderable();
        let mut pass = tex
            .begin_pass(LoadAction::DontCare, [0.0; 4], MTLRegion::full(15, 9))
            .unwrap();
        pass.fill_rect(MTLRegion::full(15, 9), [0.0, 0.0, 0.0, 1.0]);
        pass.write_pixel(14, 8, [0.25, 0.5, 0.75, 1.0]);
        // Right-edge texel (7,0) covers (14,0),(14,1).
        pass.write_pixel(14, 0, [1.0, 1.0, 1.0, 1.0]);
        pass.end_pass(StoreAction::Store).unwrap();
        let chroma_now = tex.read_plane(1).unwrap();
        assert_eq!(&chroma_now[2 * 39..2 * 40], &[191, 64]);
        assert_eq!(&chroma_now[2 * 7..2 * 8], &[128, 128]);
        assert_eq!(tex.read_plane(0).unwrap()[8 * 15 + 14], 128);
    }

    #[test]
    fn shader_write_only_and_converted_format_refuse_typed() {
        let (luma, chroma) = pattern_planes();
        // Shader-write-only: not a render target.
        let mut tex = Rgb8420Texture::new(15, 9, TextureUsage::SHADER_WRITE).unwrap();
        tex.write_plane(0, &luma).unwrap();
        tex.write_plane(1, &chroma).unwrap();
        let err = tex
            .begin_pass(LoadAction::Load, [0.0; 4], MTLRegion::full(15, 9))
            .unwrap_err();
        assert_eq!(err, TwoPlaneError::ShaderWriteOnlyRenderTarget);
        assert!(err.to_string().contains("shader-write-only"), "{err}");
        // Direct shader write refuses too, even with usage.
        let err = tex.shader_write_pixel(0, 0, [1.0; 4]).unwrap_err();
        assert_eq!(err, TwoPlaneError::ShaderWriteRefused);
        assert!(!tex.has_backing());
        assert!(tex.backing_plan().is_none());
        assert_eq!(tex.stats, TwoPlaneStats::default());

        // Read-only: sampling works, converts nothing.
        let mut tex = Rgb8420Texture::new(15, 9, TextureUsage::SHADER_READ).unwrap();
        tex.write_plane(0, &luma).unwrap();
        tex.write_plane(1, &chroma).unwrap();
        let err = tex
            .begin_pass(LoadAction::Load, [0.0; 4], MTLRegion::full(15, 9))
            .unwrap_err();
        assert_eq!(err, TwoPlaneError::RenderTargetUsageMissing);
        let px = tex.sample_pixel(2, 2).unwrap();
        assert_eq!(px, [2780.0 / 4080.0, 171.0 / 255.0, 1492.0 / 4080.0, 1.0]);
        assert!(!tex.has_backing());
        assert_eq!(tex.stats, TwoPlaneStats::default());

        // Converted-format view: refused even with
        // RENDER_TARGET usage, allocates nothing; the native
        // view format renders.
        let mut tex = renderable();
        let err = tex
            .begin_pass_as(
                Some("BGRA8Unorm"),
                LoadAction::Load,
                [0.0; 4],
                MTLRegion::full(15, 9),
            )
            .unwrap_err();
        assert_eq!(
            err,
            TwoPlaneError::ConvertedFormatRenderTarget {
                view_format: "BGRA8Unorm".to_string()
            }
        );
        assert!(!tex.has_backing());
        assert!(tex.backing_plan().is_none());
        assert_eq!(tex.stats, TwoPlaneStats::default());
        let pass = tex
            .begin_pass_as(
                Some("RGB8_420_2P"),
                LoadAction::Load,
                [0.0; 4],
                MTLRegion::full(15, 9),
            )
            .unwrap();
        pass.end_pass(StoreAction::DontCare).unwrap();
        assert_eq!(tex.read_plane(0).unwrap(), &luma[..]);
        assert_eq!(tex.read_plane(1).unwrap(), &chroma[..]);
        assert_eq!(tex.stats.conversions.store_conversions, 0);
    }

    #[test]
    fn backing_plan_refusals_are_typed() {
        assert_eq!(
            two_plane_backing_plan(15, 9, TextureUsage::SHADER_WRITE, None).unwrap_err(),
            TwoPlaneError::ShaderWriteOnlyRenderTarget
        );
        assert_eq!(
            two_plane_backing_plan(15, 9, TextureUsage::RENDER_TARGET, Some("RGBA32Float"))
                .unwrap_err(),
            TwoPlaneError::ConvertedFormatRenderTarget {
                view_format: "RGBA32Float".to_string()
            }
        );
        let plan = two_plane_backing_plan(
            15,
            9,
            TextureUsage::SHADER_WRITE | TextureUsage::RENDER_TARGET,
            None,
        )
        .unwrap();
        assert_eq!(plan.format, BiplanarFormat::Rgb8420);
        assert_eq!(plan.metal_format_value, RGB8_420_2P_METAL_FORMAT);
    }
}
