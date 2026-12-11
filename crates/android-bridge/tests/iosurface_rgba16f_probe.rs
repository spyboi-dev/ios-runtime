//! Probe gate (verify/iosurface-rgba16f): an RGBA16F
//! IOSurface presents through the frame sink as converted
//! opaque RGBA8, a truncated front buffer is refused
//! without disturbing the retained frame, and the BGRA8
//! scanout path is retained.

use android_bridge::frame::{iosurface_scanout_frame, FrameSink, IOSurfaceScanoutError};
use darwin_kernel::iokit::{
    iosurface_allocate, IOSurfaceFrontBufferError, IOSURFACE_FORMAT_BGRA,
    IOSURFACE_FORMAT_RGHA,
};

fn put_half_pixel(src: &mut [u8], bytes_per_row: usize, x: usize, y: usize, rgba: [u16; 4]) {
    let at = y * bytes_per_row + x * 8;
    for (i, channel) in rgba.iter().enumerate() {
        src[at + i * 2..at + i * 2 + 2].copy_from_slice(&channel.to_le_bytes());
    }
}

/// A 4x2 RGhA surface whose pixels walk the conversion
/// table: 0.0, 0.5, 1.0, above-1.0 clamp, negative clamp,
/// NaN, and a stored alpha of 0 that must still present
/// opaque.
fn rgba16f_surface() -> (darwin_kernel::iokit::IOSurfaceAllocation, Vec<u8>) {
    let surface = iosurface_allocate(4, 2, IOSURFACE_FORMAT_RGHA, 8).unwrap();
    let bpr = surface.bytes_per_row();
    let mut pixels = vec![0u8; surface.total_size];
    put_half_pixel(&mut pixels, bpr, 0, 0, [0x0000, 0x3800, 0x3c00, 0x0000]);
    put_half_pixel(&mut pixels, bpr, 1, 0, [0x4000, 0xbc00, 0x7e00, 0x3c00]);
    put_half_pixel(&mut pixels, bpr, 2, 0, [0x3400, 0x3400, 0x3400, 0x3800]);
    put_half_pixel(&mut pixels, bpr, 3, 0, [0x3c00, 0x3c00, 0x3c00, 0x3c00]);
    put_half_pixel(&mut pixels, bpr, 0, 1, [0x7c00, 0xfc00, 0x0001, 0x0000]);
    put_half_pixel(&mut pixels, bpr, 1, 1, [0x3800, 0x0000, 0x4000, 0x0000]);
    put_half_pixel(&mut pixels, bpr, 2, 1, [0x0000, 0x0000, 0x0000, 0x0000]);
    put_half_pixel(&mut pixels, bpr, 3, 1, [0x3c00, 0x3800, 0x3400, 0xbc00]);
    (surface, pixels)
}

const EXPECTED_RGBA8: [u8; 32] = [
    0, 128, 255, 255, // (0.0, 0.5, 1.0), stored alpha 0 -> opaque
    255, 0, 0, 255, // (2.0 clamp, -1.0 clamp, NaN)
    64, 64, 64, 255, // (0.25, 0.25, 0.25)
    255, 255, 255, 255, // (1.0, 1.0, 1.0)
    255, 0, 0, 255, // (+inf, -inf, subnormal)
    128, 0, 255, 255, // (0.5, 0.0, 2.0 clamp)
    0, 0, 0, 255, // (0.0, 0.0, 0.0) still opaque
    255, 128, 64, 255, // (1.0, 0.5, 0.25), stored alpha -1.0
];

#[test]
fn probe_rgba16f_surface_presents_converted_rgba8() {
    let (surface, pixels) = rgba16f_surface();
    let frame = iosurface_scanout_frame(&surface, &pixels).unwrap();
    assert_eq!((frame.width, frame.height, frame.stride), (4, 2, 16));
    assert_eq!(frame.rgba, EXPECTED_RGBA8);
    assert_eq!(frame.pixel(0, 0), Some([0, 128, 255, 255]));
    assert_eq!(frame.pixel(3, 1), Some([255, 128, 64, 255]));

    // Through the sink: the converted frame is what the
    // launcher pulls.
    let mut sink = FrameSink::new();
    sink.deliver_iosurface(&surface, &pixels).unwrap();
    assert_eq!(sink.latest_dimensions(), Some((4, 2, 16)));
    let mut out = vec![0u8; 32];
    assert_eq!(sink.pull(&mut out), 32);
    assert_eq!(out, EXPECTED_RGBA8);
}

#[test]
fn probe_rgba16f_unaligned_source_presents_identically() {
    // Scanout rows are not guaranteed half-aligned; the
    // conversion copies bytes out instead of loading
    // halves in place, so an odd-offset source presents
    // the same frame.
    let (surface, pixels) = rgba16f_surface();
    let mut shifted = vec![0xaau8];
    shifted.extend_from_slice(&pixels);
    let frame = iosurface_scanout_frame(&surface, &shifted[1..]).unwrap();
    assert_eq!(frame.rgba, EXPECTED_RGBA8);
}

#[test]
fn probe_truncated_front_buffer_refused_frame_retained() {
    let (surface, pixels) = rgba16f_surface();
    let mut sink = FrameSink::new();
    sink.deliver_iosurface(&surface, &pixels).unwrap();

    // Cut the buffer inside the final visible row: the
    // present is refused typed and the retained frame
    // stays the good one.
    let bpr = surface.bytes_per_row();
    let needed = bpr + 4 * 8;
    let err = sink.deliver_iosurface(&surface, &pixels[..needed - 1]).unwrap_err();
    assert_eq!(
        err,
        IOSurfaceScanoutError::FrontBuffer(IOSurfaceFrontBufferError::Truncated {
            needed,
            alloc_size: needed - 1
        })
    );
    let mut out = vec![0u8; 32];
    assert_eq!(sink.pull(&mut out), 32);
    assert_eq!(out, EXPECTED_RGBA8);

    // A buffer ending exactly at the final visible byte
    // (no trailing row padding) still presents.
    sink.deliver_iosurface(&surface, &pixels[..needed]).unwrap();
    assert_eq!(sink.pull(&mut out), 32);
    assert_eq!(out, EXPECTED_RGBA8);
}

#[test]
fn probe_bgra8_scanout_path_retained() {
    // The BGRA8 path converts by channel order only:
    // stored B, G, R, A presents as R, G, B, A.
    let surface = iosurface_allocate(2, 1, IOSURFACE_FORMAT_BGRA, 4).unwrap();
    let mut pixels = vec![0u8; surface.total_size];
    pixels[0..4].copy_from_slice(&[10, 20, 30, 40]);
    pixels[4..8].copy_from_slice(&[50, 60, 70, 80]);
    let frame = iosurface_scanout_frame(&surface, &pixels).unwrap();
    assert_eq!(frame.rgba, vec![30, 20, 10, 40, 70, 60, 50, 80]);
}

#[test]
fn probe_planar_surface_refused_at_scanout() {
    // A biplanar allocation is not a front buffer: the
    // scanout validation refuses it before any pixel
    // format dispatch.
    let surface = iosurface_allocate(4, 2, darwin_kernel::iokit::IOSURFACE_FORMAT_420V, 1).unwrap();
    let pixels = vec![0u8; surface.total_size];
    assert_eq!(
        iosurface_scanout_frame(&surface, &pixels).unwrap_err(),
        IOSurfaceScanoutError::FrontBuffer(IOSurfaceFrontBufferError::Planar { plane_count: 2 })
    );
}
