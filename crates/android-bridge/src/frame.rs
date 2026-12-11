//! Frame delivery to Android: the latest rendered RGBA frame, a
//! push callback for the launcher, and a pull copy.
//!
//! The bridge renders a window through UIKit into RGBA bytes and
//! hands them to Android two ways. A registered callback gets
//! each frame as it renders. The launcher can also pull the latest
//! frame into its own buffer. The bytes are row-major, top to
//! bottom, four bytes per pixel, `stride` bytes per row.
//!
//! IOSurface front buffers enter through the same sink: a
//! surface is validated as a scanout front buffer (non-planar,
//! 1×1 element, row bounds checked against the allocation) and
//! converted to the RGBA8 frame the launcher consumes. `RGhA`
//! (RGBA16F) half-float rows convert to opaque RGBA8 with
//! unaligned-safe reads; the `BGRA` path converts by channel
//! order; `RGBA` copies its visible rows. A refused front
//! buffer delivers nothing, so the retained frame stays the
//! last good one.

use darwin_kernel::iokit::{
    iosurface_convert_rgba16f_to_rgba8, iosurface_validate_allocation_front_buffer,
    IOSurfaceAllocation, IOSurfaceFrontBufferError, IOSURFACE_FORMAT_BGRA,
    IOSURFACE_FORMAT_RGHA, IOSURFACE_FORMAT_RGBA,
};

/// Push callback: RGBA bytes, width, height, stride in bytes.
/// The bytes are valid only for the call.
pub type FrameCallback = extern "C" fn(data: *const u8, width: u32, height: u32, stride: u32);

/// One rendered frame.
#[derive(Debug, Clone)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub rgba: Vec<u8>,
}

impl Frame {
    pub fn pixel(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let at = (y * self.stride + x * 4) as usize;
        Some([
            self.rgba[at],
            self.rgba[at + 1],
            self.rgba[at + 2],
            self.rgba[at + 3],
        ])
    }
}

/// Why an IOSurface front buffer was refused at scanout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IOSurfaceScanoutError {
    /// The surface failed front-buffer validation (planar,
    /// narrow rows, truncated final row, overflow).
    FrontBuffer(IOSurfaceFrontBufferError),
    /// The surface validated but its pixel format has no
    /// scanout conversion (the biplanar video formats are
    /// refused earlier, as planar).
    UnsupportedFormat { pixel_format: u32 },
}

impl From<IOSurfaceFrontBufferError> for IOSurfaceScanoutError {
    fn from(err: IOSurfaceFrontBufferError) -> Self {
        Self::FrontBuffer(err)
    }
}

impl std::fmt::Display for IOSurfaceScanoutError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::FrontBuffer(err) => write!(f, "{}", err),
            Self::UnsupportedFormat { pixel_format } => write!(
                f,
                "IOSurface format {:#010x} has no scanout conversion",
                pixel_format
            ),
        }
    }
}

impl std::error::Error for IOSurfaceScanoutError {}

/// Convert an IOSurface front buffer to the tightly packed
/// RGBA8 frame the launcher consumes. The surface is
/// validated first (non-planar, 1×1 element, rows covering
/// the visible width, final visible row inside `pixels`),
/// so no conversion reads past the allocation. `RGhA`
/// half-float rows convert to opaque RGBA8; `BGRA` swaps
/// to RGBA channel order; `RGBA` copies its visible rows.
pub fn iosurface_scanout_frame(
    allocation: &IOSurfaceAllocation,
    pixels: &[u8],
) -> Result<Frame, IOSurfaceScanoutError> {
    let front = iosurface_validate_allocation_front_buffer(allocation, pixels.len())?;
    let width = front.width as u32;
    let height = front.height as u32;
    let stride = width * 4;
    let mut rgba = vec![0u8; front.width * front.height * 4];
    match allocation.pixel_format {
        IOSURFACE_FORMAT_RGHA => {
            iosurface_convert_rgba16f_to_rgba8(
                pixels,
                front.width,
                front.height,
                front.bytes_per_row,
                &mut rgba,
            )?;
        }
        IOSURFACE_FORMAT_RGBA | IOSURFACE_FORMAT_BGRA => {
            let swap = allocation.pixel_format == IOSURFACE_FORMAT_BGRA;
            for y in 0..front.height {
                let src = y * front.bytes_per_row;
                let dst = y * front.visible_row_bytes;
                rgba[dst..dst + front.visible_row_bytes]
                    .copy_from_slice(&pixels[src..src + front.visible_row_bytes]);
                if swap {
                    for pixel in rgba[dst..dst + front.visible_row_bytes].chunks_exact_mut(4) {
                        pixel.swap(0, 2);
                    }
                }
            }
        }
        pixel_format => {
            return Err(IOSurfaceScanoutError::UnsupportedFormat { pixel_format });
        }
    }
    Ok(Frame {
        width,
        height,
        stride,
        rgba,
    })
}

/// Holds the latest frame and the push callback.
#[derive(Debug, Default)]
pub struct FrameSink {
    callback: Option<FrameCallback>,
    latest: Option<Frame>,
}

impl FrameSink {
    pub const fn new() -> Self {
        Self {
            callback: None,
            latest: None,
        }
    }

    /// Register a push callback, or clear it with `None`. The
    /// latest frame is not re-sent on registration.
    pub fn register_callback(&mut self, cb: Option<FrameCallback>) {
        self.callback = cb;
    }

    /// Present an IOSurface front buffer: validate it,
    /// convert it to an RGBA8 frame, and deliver that
    /// frame. A refused front buffer delivers nothing;
    /// the retained frame stays the last good one.
    pub fn deliver_iosurface(
        &mut self,
        allocation: &IOSurfaceAllocation,
        pixels: &[u8],
    ) -> Result<(), IOSurfaceScanoutError> {
        let frame = iosurface_scanout_frame(allocation, pixels)?;
        self.deliver(frame);
        Ok(())
    }

    /// Store a frame as latest and push it to the callback.
    pub fn deliver(&mut self, frame: Frame) {
        if let Some(cb) = self.callback {
            cb(frame.rgba.as_ptr(), frame.width, frame.height, frame.stride);
        }
        self.latest = Some(frame);
    }

    pub fn latest_dimensions(&self) -> Option<(u32, u32, u32)> {
        self.latest
            .as_ref()
            .map(|f| (f.width, f.height, f.stride))
    }

    /// Copy the latest frame's RGBA bytes into `dst`. Returns the
    /// bytes copied, or a negative code: -1 no frame yet, -2 the
    /// buffer is too small.
    pub fn pull(&self, dst: &mut [u8]) -> i32 {
        match &self.latest {
            None => -1,
            Some(frame) => {
                if dst.len() < frame.rgba.len() {
                    return -2;
                }
                dst[..frame.rgba.len()].copy_from_slice(&frame.rgba);
                frame.rgba.len() as i32
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn red_frame() -> Frame {
        let mut rgba = vec![255u8; 4 * 4 * 4];
        rgba[0] = 255;
        rgba[1] = 0;
        rgba[2] = 0;
        Frame {
            width: 4,
            height: 4,
            stride: 16,
            rgba,
        }
    }

    extern "C" fn record(
        data: *const u8,
        width: u32,
        height: u32,
        stride: u32,
    ) {
        let seen = unsafe { std::slice::from_raw_parts(data, (height * stride) as usize) };
        let mut slot = CALLBACK_SEEN.lock().unwrap();
        *slot = Some((width, height, stride, seen.to_vec()));
    }

    static CALLBACK_SEEN: std::sync::Mutex<Option<(u32, u32, u32, Vec<u8>)>> =
        std::sync::Mutex::new(None);

    #[test]
    fn callback_receives_frame_and_pull_copies_it() {
        *CALLBACK_SEEN.lock().unwrap() = None;
        let mut sink = FrameSink::new();
        sink.register_callback(Some(record));
        sink.deliver(red_frame());
        let (w, h, stride, bytes) = CALLBACK_SEEN.lock().unwrap().take().unwrap();
        assert_eq!((w, h, stride), (4, 4, 16));
        assert_eq!(bytes.len(), 64);
        assert_eq!(&bytes[0..4], &[255, 0, 0, 255]);
        assert_eq!(sink.latest_dimensions(), Some((4, 4, 16)));
        let mut out = vec![0u8; 64];
        assert_eq!(sink.pull(&mut out), 64);
        assert_eq!(&out[0..4], &[255, 0, 0, 255]);
    }

    #[test]
    fn pull_fails_without_a_frame_or_with_a_small_buffer() {
        let mut sink = FrameSink::new();
        let mut out = vec![0u8; 64];
        assert_eq!(sink.pull(&mut out), -1);
        assert_eq!(sink.latest_dimensions(), None);
        sink.deliver(red_frame());
        let mut small = vec![0u8; 10];
        assert_eq!(sink.pull(&mut small), -2);
        // Clearing the callback stops pushes but keeps the frame.
        sink.register_callback(None);
        sink.deliver(red_frame());
        assert_eq!(sink.pull(&mut out), 64);
    }

    #[test]
    fn frame_pixel_is_bounds_checked() {
        let frame = red_frame();
        assert_eq!(frame.pixel(0, 0), Some([255, 0, 0, 255]));
        assert_eq!(frame.pixel(3, 3), Some([255, 255, 255, 255]));
        assert_eq!(frame.pixel(4, 0), None);
        assert_eq!(frame.pixel(0, 4), None);
    }
}
