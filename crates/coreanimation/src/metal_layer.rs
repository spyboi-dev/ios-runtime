//! CAMetalLayer: the layer that displays Metal drawables.
//!
//! A real CAMetalLayer hands out drawables backed by a Metal
//! texture and presents them to the compositor. This one hands
//! out real `MTLTexture` drawables from the device at the
//! layer's drawable size and records every presented frame id,
//! in order. No compositing happens here: presenting records the
//! frame, it does not put pixels on a screen.

use metal_compat::{MetalError, MTLDevice, MTLTexture};

/// A Metal-backed layer.
#[derive(Debug)]
pub struct CAMetalLayer {
    pub drawable_width: u32,
    pub drawable_height: u32,
    pub pixel_format: String,
    pub framebuffer_only: bool,
    pub presents_with_transaction: bool,
    presented: Vec<u32>,
    next_drawable_id: u32,
}

impl CAMetalLayer {
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            drawable_width: width,
            drawable_height: height,
            pixel_format: "bgra8Unorm".to_string(),
            framebuffer_only: true,
            presents_with_transaction: false,
            presented: Vec::new(),
            next_drawable_id: 1,
        }
    }

    pub fn set_drawable_size(&mut self, width: u32, height: u32) {
        self.drawable_width = width;
        self.drawable_height = height;
    }

    pub fn set_pixel_format(&mut self, format: &str) {
        self.pixel_format = format.to_string();
    }

    /// The next drawable: a real texture at the drawable size.
    pub fn next_drawable(&mut self, device: &MTLDevice) -> Result<MTLTexture, MetalError> {
        let id = self.next_drawable_id;
        self.next_drawable_id += 1;
        device.new_texture(id, self.drawable_width, self.drawable_height, &self.pixel_format)
    }

    /// Present a drawable's frame id, in order.
    pub fn present(&mut self, drawable_id: u32) {
        self.presented.push(drawable_id);
    }

    pub fn presented_count(&self) -> usize {
        self.presented.len()
    }

    pub fn presented_frames(&self) -> &[u32] {
        &self.presented
    }

    pub fn last_presented(&self) -> Option<u32> {
        self.presented.last().copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use coregraphics::CGColor;

    #[test]
    fn drawable_is_a_real_texture() {
        let device = MTLDevice::default_device();
        let mut layer = CAMetalLayer::new(4, 4);
        let mut texture = layer.next_drawable(&device).unwrap();
        assert_eq!((texture.width, texture.height), (4, 4));
        texture.set_pixel(2, 2, CGColor::new(1.0, 0.0, 0.0, 1.0));
        assert_eq!(texture.pixel(2, 2), Some([255, 0, 0, 255]));
        layer.present(texture.id);
        assert_eq!(layer.presented_count(), 1);
        assert_eq!(layer.last_presented(), Some(1));
    }

    #[test]
    fn resize_changes_next_drawable() {
        let device = MTLDevice::default_device();
        let mut layer = CAMetalLayer::new(4, 4);
        let first = layer.next_drawable(&device).unwrap();
        assert_eq!(first.id, 1);
        layer.set_drawable_size(8, 2);
        let second = layer.next_drawable(&device).unwrap();
        assert_eq!(second.id, 2);
        assert_eq!((second.width, second.height), (8, 2));
        layer.present(first.id);
        layer.present(second.id);
        assert_eq!(layer.presented_frames(), &[1, 2]);
    }

    #[test]
    fn zero_size_drawable_is_an_error() {
        let device = MTLDevice::default_device();
        let mut layer = CAMetalLayer::new(0, 4);
        assert!(layer.next_drawable(&device).is_err());
    }
}
