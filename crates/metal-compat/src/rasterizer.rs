//! CPU rasterizer: executes the recorded Vulkan commands from a
//! Metal render pass into real pixels. No GPU is involved. The
//! framebuffer is RGBA8 with a depth buffer; clear, triangle
//! rasterization with barycentric color interpolation, and a depth
//! test. A real Vulkan software device (lavapipe) is exercised
//! separately in `vulkan.rs` on x86_64 hosts.

use super::MetalError;
use super::VulkanCommand;

/// One vertex: NDC position plus an RGBA color.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Vertex {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub color: [f32; 4],
}

impl Vertex {
    pub fn new(x: f32, y: f32, z: f32, color: [f32; 4]) -> Self {
        Self { x, y, z, color }
    }
}

/// One triangle: three vertices in NDC space.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Triangle(pub [Vertex; 3]);

/// The standard test triangle: red, apex up, base down.
pub fn test_triangle() -> Triangle {
    let red = [1.0, 0.0, 0.0, 1.0];
    Triangle([
        Vertex::new(-0.5, -0.5, 0.0, red),
        Vertex::new(0.5, -0.5, 0.0, red),
        Vertex::new(0.0, 0.5, 0.0, red),
    ])
}

/// Blend factors, numbered as MTLBlendFactor:
/// 0 Zero, 1 One, 2 SourceColor, 3 OneMinusSourceColor,
/// 4 SourceAlpha, 5 OneMinusSourceAlpha,
/// 6 DestinationColor, 7 OneMinusDestinationColor,
/// 8 DestinationAlpha, 9 OneMinusDestinationAlpha.
pub fn blend_factor(code: u32, src: [f32; 4], dst: [f32; 4], channel: usize) -> f32 {
    match code {
        0 => 0.0,
        1 => 1.0,
        2 => src[channel],
        3 => 1.0 - src[channel],
        4 => src[3],
        5 => 1.0 - src[3],
        6 => dst[channel],
        7 => 1.0 - dst[channel],
        8 => dst[3],
        9 => 1.0 - dst[3],
        _ => 1.0,
    }
}

/// Fixed-function blend state (Add operation only):
/// out = src * src_factor + dst * dst_factor, per
/// channel group (RGB factors for channels 0-2, alpha
/// factors for channel 3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlendState {
    pub src_rgb: u32,
    pub dst_rgb: u32,
    pub src_alpha: u32,
    pub dst_alpha: u32,
}

/// Depth test state. `compare` is numbered as
/// MTLCompareFunction: 0 Never, 1 Less, 2 Equal,
/// 3 LessEqual, 4 Greater, 5 NotEqual,
/// 6 GreaterEqual, 7 Always.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DepthState {
    pub compare: u32,
    pub write: bool,
}

impl DepthState {
    /// The legacy guest-Metal default when a pass has
    /// no depth attachment: nearer (smaller z) wins,
    /// depth written, buffer cleared per draw.
    pub const LEGACY: DepthState = DepthState {
        compare: 1,
        write: true,
    };

    fn passes(&self, z: f32, stored: f32) -> bool {
        match self.compare {
            0 => false,
            1 => z < stored,
            2 => z == stored,
            3 => z <= stored,
            4 => z > stored,
            5 => z != stored,
            6 => z >= stored,
            _ => true,
        }
    }
}

/// RGBA8 framebuffer with a depth buffer.
#[derive(Debug, Clone)]
pub struct Framebuffer {
    pub width: u32,
    pub height: u32,
    pixels: Vec<u8>,
    depth: Vec<f32>,
}

impl Framebuffer {
    pub fn new(width: u32, height: u32) -> Result<Self, MetalError> {
        if width == 0 || height == 0 {
            return Err(MetalError::InvalidSize { length: 0 });
        }
        let count = (width as usize)
            .checked_mul(height as usize)
            .ok_or(MetalError::InvalidSize { length: 0 })?;
        Ok(Self {
            width,
            height,
            pixels: vec![0; count * 4],
            depth: vec![f32::INFINITY; count],
        })
    }

    /// Wrap existing RGBA8 pixels (a render target's
    /// current contents) with a fresh depth buffer, so a
    /// draw can continue into the same target.
    pub fn from_rgba(width: u32, height: u32, rgba: Vec<u8>) -> Result<Self, MetalError> {
        let count = (width as usize)
            .checked_mul(height as usize)
            .ok_or(MetalError::InvalidSize { length: 0 })?;
        if width == 0 || height == 0 || rgba.len() != count * 4 {
            return Err(MetalError::InvalidSize { length: rgba.len() });
        }
        Ok(Self {
            width,
            height,
            pixels: rgba,
            depth: vec![f32::INFINITY; count],
        })
    }

    pub fn clear(&mut self, color: [f32; 4]) {
        let rgba = f32_to_rgba_u8(color);
        for px in self.pixels.chunks_exact_mut(4) {
            px.copy_from_slice(&rgba);
        }
        for d in self.depth.iter_mut() {
            *d = f32::INFINITY;
        }
    }

    /// Wrap existing pixels plus an existing depth
    /// buffer (a depth attachment's stored depths), so
    /// depth persists across passes.
    pub fn from_rgba_depth(
        width: u32,
        height: u32,
        rgba: Vec<u8>,
        depth: Vec<f32>,
    ) -> Result<Self, MetalError> {
        let count = (width as usize)
            .checked_mul(height as usize)
            .ok_or(MetalError::InvalidSize { length: 0 })?;
        if width == 0 || height == 0 || rgba.len() != count * 4 || depth.len() != count {
            return Err(MetalError::InvalidSize { length: rgba.len() });
        }
        Ok(Self {
            width,
            height,
            pixels: rgba,
            depth,
        })
    }

    /// Clear only the depth buffer to `value`.
    pub fn clear_depth(&mut self, value: f32) {
        for d in self.depth.iter_mut() {
            *d = value;
        }
    }

    pub fn depth(&self) -> &[f32] {
        &self.depth
    }

    pub fn pixel(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let off = ((y * self.width + x) * 4) as usize;
        Some([
            self.pixels[off],
            self.pixels[off + 1],
            self.pixels[off + 2],
            self.pixels[off + 3],
        ])
    }

    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    /// Rasterize one triangle, running `fragment` on the
    /// interpolated vertex color of every covered pixel. The
    /// barycentric interpolation and depth test are the same as
    /// `draw_triangle`; only the final color comes from the
    /// callback, which is how the MSL interpreter shades pixels.
    pub fn draw_triangle_with_fragment(
        &mut self,
        triangle: &Triangle,
        fragment: &dyn Fn([f32; 4]) -> [f32; 4],
    ) {
        self.draw_triangle_with_state(triangle, fragment, None, DepthState::LEGACY);
    }

    /// Rasterize one triangle with explicit fixed-function
    /// state: an optional blend state (None overwrites)
    /// and a depth compare/write state.
    pub fn draw_triangle_with_state(
        &mut self,
        triangle: &Triangle,
        fragment: &dyn Fn([f32; 4]) -> [f32; 4],
        blend: Option<BlendState>,
        depth_state: DepthState,
    ) {
        let v = triangle.0;
        let to_px = |x: f32, y: f32| -> (f32, f32) {
            (
                (x * 0.5 + 0.5) * self.width as f32,
                (0.5 - y * 0.5) * self.height as f32,
            )
        };
        let p0 = to_px(v[0].x, v[0].y);
        let p1 = to_px(v[1].x, v[1].y);
        let p2 = to_px(v[2].x, v[2].y);
        let area = edge(p0, p1, p2);
        if area == 0.0 {
            return;
        }
        let min_x = p0.0.min(p1.0).min(p2.0).floor().max(0.0) as u32;
        let max_x = p0.0.max(p1.0).max(p2.0).ceil().min(self.width as f32) as u32;
        let min_y = p0.1.min(p1.1).min(p2.1).floor().max(0.0) as u32;
        let max_y = p0.1.max(p1.1).max(p2.1).ceil().min(self.height as f32) as u32;
        for y in min_y..max_y {
            for x in min_x..max_x {
                let p = (x as f32 + 0.5, y as f32 + 0.5);
                let w0 = edge(p1, p2, p) / area;
                let w1 = edge(p2, p0, p) / area;
                let w2 = edge(p0, p1, p) / area;
                if w0 < 0.0 || w1 < 0.0 || w2 < 0.0 {
                    continue;
                }
                let z = w0 * v[0].z + w1 * v[1].z + w2 * v[2].z;
                let idx = (y * self.width + x) as usize;
                if !depth_state.passes(z, self.depth[idx]) {
                    continue;
                }
                let mut varying = [0.0f32; 4];
                for i in 0..4 {
                    varying[i] = w0 * v[0].color[i] + w1 * v[1].color[i] + w2 * v[2].color[i];
                }
                let src = fragment(varying);
                if depth_state.write {
                    self.depth[idx] = z;
                }
                let off = idx * 4;
                let color = match blend {
                    Some(b) => {
                        let dst = [
                            self.pixels[off] as f32 / 255.0,
                            self.pixels[off + 1] as f32 / 255.0,
                            self.pixels[off + 2] as f32 / 255.0,
                            self.pixels[off + 3] as f32 / 255.0,
                        ];
                        let mut out = [0.0f32; 4];
                        for i in 0..4 {
                            let (sf, df) = if i < 3 {
                                (b.src_rgb, b.dst_rgb)
                            } else {
                                (b.src_alpha, b.dst_alpha)
                            };
                            out[i] = src[i] * blend_factor(sf, src, dst, i)
                                + dst[i] * blend_factor(df, src, dst, i);
                        }
                        out
                    }
                    None => src,
                };
                let rgba = f32_to_rgba_u8(color);
                self.pixels[off..off + 4].copy_from_slice(&rgba);
            }
        }
    }

    /// Rasterize one triangle. NDC x/y map to pixels with +y up;
    /// pixel centers are sampled. Fragments closer in z win.
    pub fn draw_triangle(&mut self, triangle: &Triangle) {
        let v = triangle.0;
        let to_px = |x: f32, y: f32| -> (f32, f32) {
            (
                (x * 0.5 + 0.5) * self.width as f32,
                (0.5 - y * 0.5) * self.height as f32,
            )
        };
        let p0 = to_px(v[0].x, v[0].y);
        let p1 = to_px(v[1].x, v[1].y);
        let p2 = to_px(v[2].x, v[2].y);
        let area = edge(p0, p1, p2);
        if area == 0.0 {
            return;
        }
        let min_x = p0.0.min(p1.0).min(p2.0).floor().max(0.0) as u32;
        let max_x = p0.0.max(p1.0).max(p2.0).ceil().min(self.width as f32) as u32;
        let min_y = p0.1.min(p1.1).min(p2.1).floor().max(0.0) as u32;
        let max_y = p0.1.max(p1.1).max(p2.1).ceil().min(self.height as f32) as u32;
        for y in min_y..max_y {
            for x in min_x..max_x {
                let p = (x as f32 + 0.5, y as f32 + 0.5);
                let w0 = edge(p1, p2, p) / area;
                let w1 = edge(p2, p0, p) / area;
                let w2 = edge(p0, p1, p) / area;
                if w0 < 0.0 || w1 < 0.0 || w2 < 0.0 {
                    continue;
                }
                let z = w0 * v[0].z + w1 * v[1].z + w2 * v[2].z;
                let idx = (y * self.width + x) as usize;
                if z >= self.depth[idx] {
                    continue;
                }
                let mut color = [0.0f32; 4];
                for i in 0..4 {
                    color[i] = w0 * v[0].color[i] + w1 * v[1].color[i] + w2 * v[2].color[i];
                }
                self.depth[idx] = z;
                let rgba = f32_to_rgba_u8(color);
                let off = idx * 4;
                self.pixels[off..off + 4].copy_from_slice(&rgba);
            }
        }
    }
}

fn edge(a: (f32, f32), b: (f32, f32), p: (f32, f32)) -> f32 {
    (p.0 - a.0) * (b.1 - a.1) - (p.1 - a.1) * (b.0 - a.0)
}

fn f32_to_rgba_u8(color: [f32; 4]) -> [u8; 4] {
    [
        (color[0].clamp(0.0, 1.0) * 255.0).round() as u8,
        (color[1].clamp(0.0, 1.0) * 255.0).round() as u8,
        (color[2].clamp(0.0, 1.0) * 255.0).round() as u8,
        (color[3].clamp(0.0, 1.0) * 255.0).round() as u8,
    ]
}

/// Executes recorded Vulkan commands into a framebuffer. A
/// BeginRenderPass or ClearColor clears it; a Draw rasterizes the
/// supplied triangle; other commands need no pixels and are skipped.
#[derive(Debug)]
pub struct SoftwareRenderer {
    framebuffer: Framebuffer,
}

impl SoftwareRenderer {
    pub fn new(width: u32, height: u32) -> Result<Self, MetalError> {
        Ok(Self {
            framebuffer: Framebuffer::new(width, height)?,
        })
    }

    pub fn render(&mut self, commands: &[VulkanCommand], triangle: &Triangle) {
        for cmd in commands {
            match cmd {
                VulkanCommand::BeginRenderPass { clear_color }
                | VulkanCommand::ClearColor { clear_color } => {
                    self.framebuffer.clear(*clear_color)
                }
                VulkanCommand::Draw { .. } => self.framebuffer.draw_triangle(triangle),
                _ => {}
            }
        }
    }

    pub fn framebuffer(&self) -> &Framebuffer {
        &self.framebuffer
    }
}

/// Build the Metal triangle pass, translate it, and rasterize it.
/// Returns the finished framebuffer.
pub fn render_metal_triangle(
    width: u32,
    height: u32,
    clear_color: [f32; 4],
) -> Result<Framebuffer, MetalError> {
    use super::{translate_triangle, MTLDevice, MTLRenderPipelineState};
    let device = MTLDevice::default_device();
    let pipeline = MTLRenderPipelineState::new(7, "triangle", "vertex_main", "fragment_main");
    let buffer = device.new_buffer(1, 36)?;
    let mut queue = device.new_command_queue();
    let mut cmd = queue.make_command_buffer();
    translate_triangle(&mut cmd, &pipeline, &buffer, clear_color);
    let mut renderer = SoftwareRenderer::new(width, height)?;
    renderer.render(cmd.commands(), &test_triangle());
    Ok(renderer.framebuffer)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BLUE: [f32; 4] = [0.0, 0.0, 1.0, 1.0];
    const GREEN: [f32; 4] = [0.0, 1.0, 0.0, 1.0];
    const RED: [u8; 4] = [255, 0, 0, 255];

    #[test]
    fn triangle_center_is_red_and_corner_is_clear() {
        let fb = render_metal_triangle(64, 64, BLUE).unwrap();
        assert_eq!(fb.pixel(32, 32), Some(RED));
        assert_eq!(fb.pixel(0, 0), Some([0, 0, 255, 255]));
        assert_eq!(fb.pixel(63, 63), Some([0, 0, 255, 255]));
        assert_eq!(fb.pixel(64, 0), None);
    }

    #[test]
    fn second_frame_with_new_clear_color_changes_corners() {
        let first = render_metal_triangle(64, 64, BLUE).unwrap();
        let second = render_metal_triangle(64, 64, GREEN).unwrap();
        assert_eq!(first.pixel(0, 0), Some([0, 0, 255, 255]));
        assert_eq!(second.pixel(0, 0), Some([0, 255, 0, 255]));
        assert_eq!(second.pixel(32, 32), Some(RED));
    }

    #[test]
    fn depth_test_keeps_nearer_triangle() {
        let mut fb = Framebuffer::new(16, 16).unwrap();
        fb.clear(BLUE);
        let far = Triangle([
            Vertex::new(-0.5, -0.5, 0.5, [0.0, 1.0, 0.0, 1.0]),
            Vertex::new(0.5, -0.5, 0.5, [0.0, 1.0, 0.0, 1.0]),
            Vertex::new(0.0, 0.5, 0.5, [0.0, 1.0, 0.0, 1.0]),
        ]);
        let near = Triangle([
            Vertex::new(-0.5, -0.5, -0.5, [1.0, 0.0, 0.0, 1.0]),
            Vertex::new(0.5, -0.5, -0.5, [1.0, 0.0, 0.0, 1.0]),
            Vertex::new(0.0, 0.5, -0.5, [1.0, 0.0, 0.0, 1.0]),
        ]);
        fb.draw_triangle(&far);
        assert_eq!(fb.pixel(8, 8), Some([0, 255, 0, 255]));
        fb.draw_triangle(&near);
        assert_eq!(fb.pixel(8, 8), Some(RED));
        fb.draw_triangle(&far);
        assert_eq!(fb.pixel(8, 8), Some(RED));
    }

    #[test]
    fn degenerate_triangle_draws_nothing() {
        let mut fb = Framebuffer::new(16, 16).unwrap();
        fb.clear(BLUE);
        let flat = Triangle([
            Vertex::new(0.0, 0.0, 0.0, [1.0, 0.0, 0.0, 1.0]),
            Vertex::new(0.5, 0.0, 0.0, [1.0, 0.0, 0.0, 1.0]),
            Vertex::new(-0.5, 0.0, 0.0, [1.0, 0.0, 0.0, 1.0]),
        ]);
        fb.draw_triangle(&flat);
        assert_eq!(fb.pixel(8, 8), Some([0, 0, 255, 255]));
    }

    #[test]
    fn vertex_colors_interpolate_across_triangle() {
        let mut fb = Framebuffer::new(64, 64).unwrap();
        fb.clear(BLUE);
        let tri = Triangle([
            Vertex::new(-0.5, -0.5, 0.0, [1.0, 0.0, 0.0, 1.0]),
            Vertex::new(0.5, -0.5, 0.0, [0.0, 1.0, 0.0, 1.0]),
            Vertex::new(0.0, 0.5, 0.0, [0.0, 0.0, 1.0, 1.0]),
        ]);
        fb.draw_triangle(&tri);
        let center = fb.pixel(32, 32).unwrap();
        assert!(center[0] > 40 && center[0] < 220);
        assert!(center[1] > 40 && center[1] < 220);
        assert!(center[2] > 40 && center[2] < 220);
    }

    #[test]
    fn alpha_blend_mixes_over_clear_color() {
        let mut fb = Framebuffer::new(16, 16).unwrap();
        fb.clear(BLUE);
        let tri = Triangle([
            Vertex::new(-0.5, -0.5, 0.0, [1.0; 4]),
            Vertex::new(0.5, -0.5, 0.0, [1.0; 4]),
            Vertex::new(0.0, 0.5, 0.0, [1.0; 4]),
        ]);
        // src = (1,0,0,0.5); SrcAlpha / OneMinusSrcAlpha.
        let blend = BlendState {
            src_rgb: 4,
            dst_rgb: 5,
            src_alpha: 1,
            dst_alpha: 0,
        };
        fb.draw_triangle_with_state(
            &tri,
            &|_| [1.0, 0.0, 0.0, 0.5],
            Some(blend),
            DepthState::LEGACY,
        );
        // 0.5*red + 0.5*blue = (128, 0, 128).
        assert_eq!(fb.pixel(8, 8), Some([128, 0, 128, 128]));
    }

    #[test]
    fn depth_state_greater_keeps_farther_and_nowrite_does_not_occlude() {
        let mut fb = Framebuffer::new(16, 16).unwrap();
        fb.clear(BLUE);
        fb.clear_depth(0.5);
        let near = Triangle([
            Vertex::new(-0.5, -0.5, 0.25, [1.0; 4]),
            Vertex::new(0.5, -0.5, 0.25, [1.0; 4]),
            Vertex::new(0.0, 0.5, 0.25, [1.0; 4]),
        ]);
        let far = Triangle([
            Vertex::new(-0.5, -0.5, 0.75, [1.0; 4]),
            Vertex::new(0.5, -0.5, 0.75, [1.0; 4]),
            Vertex::new(0.0, 0.5, 0.75, [1.0; 4]),
        ]);
        let greater = DepthState {
            compare: 4,
            write: true,
        };
        fb.draw_triangle_with_state(&near, &|_| [1.0, 0.0, 0.0, 1.0], None, greater);
        assert_eq!(fb.pixel(8, 8), Some([0, 0, 255, 255]));
        fb.draw_triangle_with_state(&far, &|_| [0.0, 1.0, 0.0, 1.0], None, greater);
        assert_eq!(fb.pixel(8, 8), Some([0, 255, 0, 255]));
        // Less with no write: near passes but does not
        // store depth, so a later far Less draw still
        // loses to the stored 0.75... near (0.25) wins
        // visually, then far fails Less vs stored 0.75.
        let less_nowrite = DepthState {
            compare: 1,
            write: false,
        };
        fb.draw_triangle_with_state(&near, &|_| [1.0, 0.0, 0.0, 1.0], None, less_nowrite);
        assert_eq!(fb.pixel(8, 8), Some(RED));
        fb.draw_triangle_with_state(&far, &|_| [0.0, 1.0, 0.0, 1.0], None, less_nowrite);
        assert_eq!(fb.pixel(8, 8), Some(RED));
    }

    #[test]
    fn framebuffer_rejects_zero_size() {
        assert!(Framebuffer::new(0, 16).is_err());
        assert!(Framebuffer::new(16, 0).is_err());
    }
}
