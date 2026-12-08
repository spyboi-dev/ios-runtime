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
                let mut varying = [0.0f32; 4];
                for i in 0..4 {
                    varying[i] = w0 * v[0].color[i] + w1 * v[1].color[i] + w2 * v[2].color[i];
                }
                let color = fragment(varying);
                self.depth[idx] = z;
                let rgba = f32_to_rgba_u8(color);
                let off = idx * 4;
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
    fn framebuffer_rejects_zero_size() {
        assert!(Framebuffer::new(0, 16).is_err());
        assert!(Framebuffer::new(16, 0).is_err());
    }
}
