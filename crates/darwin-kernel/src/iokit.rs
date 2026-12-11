//! IOKit: a mock device registry in the shape of
//! `IORegistryEntry` / `IOService`.
//!
//! Milestone 43. A real IOKit registry is a tree of device
//! objects with properties, parents, and children, matched by
//! class and name. This registry keeps that shape in process:
//! services register with a class name and string properties,
//! children attach to parents, and lookups run by name, by
//! class, or by parent. It is a registry, not a driver: no
//! hardware is probed, and the properties are the ones the
//! caller registered. The well-known service names here
//! (`IOPlatformExpertDevice`, `AppleARMPE`, and the rest) are
//! the names iOS device trees use; the registry only holds
//! entries the runtime or a test put there. The module
//! also carries the IOSurface allocation core: format
//! classification, lossless-format refusal, and the
//! 64-byte aligned plane geometry a linear allocation
//! reports, plus the per-surface writer registry that
//! orders shader-read-only imports against writes other
//! contexts already submitted.

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// IOKit class of the kernel network stack service. configd's
/// InterfaceNamer waits for this service before it publishes
/// interface names; without it, `SCNetworkInterfaceCopyAll`
/// callers block until the namer's stack timeout.
pub const IO_NETWORK_STACK_CLASS: &str = "IONetworkStack";

/// User client class the network stack vends to userspace.
pub const IO_NETWORK_STACK_USER_CLIENT: &str = "IONetworkStackUserClient";

/// Provider class the network stack matches against.
pub const IO_RESOURCES_CLASS: &str = "IOResources";

/// IOSurface property alignment. Surfaces are handed to
/// the GPU/display path, which requires 64-byte aligned
/// plane offsets and row strides; the alignment masks
/// IOSurface reports for both properties are 63, so
/// `IOSurfaceAlignProperty` rounds to a 64-byte
/// boundary.
pub const IOSURFACE_ALIGN_MASK: usize = 63;

/// Alignment masks for (plane offset, bytes per row).
pub fn iosurface_property_alignment() -> (usize, usize) {
    (IOSURFACE_ALIGN_MASK, IOSURFACE_ALIGN_MASK)
}

/// `IOSurfaceAlignProperty`: round `value` up to the
/// boundary `mask` describes.
pub fn iosurface_align_property(value: usize, mask: usize) -> usize {
    (value + mask) & !mask
}

/// Aligned bytes-per-row for a plane `width` pixels wide
/// with `bytes_per_element` bytes per pixel: always a
/// multiple of 64.
pub fn iosurface_bytes_per_row(width: usize, bytes_per_element: usize) -> usize {
    let (_, row_mask) = iosurface_property_alignment();
    iosurface_align_property(width * bytes_per_element, row_mask)
}

/// Aligned plane offset: always a multiple of 64.
pub fn iosurface_plane_offset(offset: usize) -> usize {
    let (offset_mask, _) = iosurface_property_alignment();
    iosurface_align_property(offset, offset_mask)
}

/// An IOSurface pixel format: an OSType FourCC stored
/// big-endian, so `BGRA` is `0x4247_5241`.
pub const fn iosurface_fourcc(bytes: [u8; 4]) -> u32 {
    u32::from_be_bytes(bytes)
}

/// Apple lossless-compressed IOSurface formats named by the
/// oracle (`docs/reference/idroid.md`, round 18): `&w3r`,
/// `&b38`, `&RhA`, "and the rest of the family". The family
/// shares the `&` lead byte, and classification keys on it,
/// so an unlisted `&`-led code is refused as lossless too.
/// That is the safe side: nothing here compresses or
/// decompresses these formats, so allocating one would hand
/// the caller blank tiles, while refusing at allocation
/// lets it retry with a linear format.
pub const IOSURFACE_FORMAT_LOSSLESS_W3R: u32 = iosurface_fourcc(*b"&w3r");
pub const IOSURFACE_FORMAT_LOSSLESS_B38: u32 = iosurface_fourcc(*b"&b38");
pub const IOSURFACE_FORMAT_LOSSLESS_RHA: u32 = iosurface_fourcc(*b"&RhA");

/// The lossless family members the oracle names. The family
/// rule in [`classify_iosurface_format`] covers the rest.
pub const IOSURFACE_LOSSLESS_FORMATS: [u32; 3] = [
    IOSURFACE_FORMAT_LOSSLESS_W3R,
    IOSURFACE_FORMAT_LOSSLESS_B38,
    IOSURFACE_FORMAT_LOSSLESS_RHA,
];

/// Linear IOSurface formats this runtime allocates. `BGRA`
/// and `RGBA` are the 32-bit FourCCs
/// (`kCVPixelFormatType_32BGRA` / `32RGBA`); metal-compat
/// names the same byte orders `BGRA8Unorm` / `RGBA8Unorm`.
/// `420v` and `x420` are the biplanar video formats
/// metal-compat's `BiplanarFormat` names. `RGhA` is the
/// RGBA16F format (`kCVPixelFormatType_64RGBAHalf`): four
/// IEEE half-float channels, eight bytes per pixel, the
/// wide-gamut/EDR surface `kCAContentsFormatRGBA16Float`
/// contents allocate.
pub const IOSURFACE_FORMAT_BGRA: u32 = iosurface_fourcc(*b"BGRA");
pub const IOSURFACE_FORMAT_RGBA: u32 = iosurface_fourcc(*b"RGBA");
pub const IOSURFACE_FORMAT_RGHA: u32 = iosurface_fourcc(*b"RGhA");
pub const IOSURFACE_FORMAT_420V: u32 = iosurface_fourcc(*b"420v");
pub const IOSURFACE_FORMAT_X420: u32 = iosurface_fourcc(*b"x420");

/// Bytes per pixel of an `RGhA` surface: four half-float
/// channels.
pub const IOSURFACE_RGHA_BYTES_PER_PIXEL: usize = 8;

/// `kIOReturnUnsupported` (`IOKit/IOReturn.h`): the refusal
/// a user-client caller surfaces for a format it cannot
/// back.
pub const IO_RETURN_UNSUPPORTED: i32 = 0xe000_02c7u32 as i32;
/// `kIOReturnBadArgument`.
pub const IO_RETURN_BAD_ARGUMENT: i32 = 0xe000_02c2u32 as i32;
/// `kIOReturnNoMemory`.
pub const IO_RETURN_NO_MEMORY: i32 = 0xe000_02bdu32 as i32;

/// What an IOSurface pixel format is to this runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IOSurfaceFormatClass {
    /// An Apple lossless-compressed format (`&`-led
    /// FourCC). Refused at allocation; the caller retries
    /// linear.
    Lossless,
    /// A linear format [`iosurface_allocate`] allocates
    /// with 64-byte aligned geometry.
    Linear,
    /// Anything else. Refused typed rather than allocated
    /// blank.
    Unknown,
}

/// Classify an IOSurface pixel format. The lossless family
/// is every `&`-led FourCC (see
/// [`IOSURFACE_LOSSLESS_FORMATS`]); the linear set is the
/// formats this runtime allocates.
pub fn classify_iosurface_format(pixel_format: u32) -> IOSurfaceFormatClass {
    if pixel_format.to_be_bytes()[0] == b'&' {
        return IOSurfaceFormatClass::Lossless;
    }
    match pixel_format {
        IOSURFACE_FORMAT_BGRA
        | IOSURFACE_FORMAT_RGBA
        | IOSURFACE_FORMAT_RGHA
        | IOSURFACE_FORMAT_420V
        | IOSURFACE_FORMAT_X420 => IOSurfaceFormatClass::Linear,
        _ => IOSurfaceFormatClass::Unknown,
    }
}

/// One plane of an allocated surface: its geometry and its
/// place in the allocation. `bytes_per_row` and `offset`
/// are 64-byte aligned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IOSurfacePlane {
    pub index: usize,
    pub width: usize,
    pub height: usize,
    pub bytes_per_element: usize,
    pub bytes_per_row: usize,
    pub offset: usize,
    pub size: usize,
}

/// A surface allocation: the geometry a caller backs with
/// memory. This core computes geometry only; it owns no
/// pixel storage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IOSurfaceAllocation {
    pub width: usize,
    pub height: usize,
    pub pixel_format: u32,
    pub planes: Vec<IOSurfacePlane>,
    pub total_size: usize,
}

impl IOSurfaceAllocation {
    pub fn plane_count(&self) -> usize {
        self.planes.len()
    }

    pub fn plane(&self, index: usize) -> Option<&IOSurfacePlane> {
        self.planes.get(index)
    }

    /// Bytes per row of plane 0.
    pub fn bytes_per_row(&self) -> usize {
        self.planes[0].bytes_per_row
    }
}

/// Why an IOSurface allocation was refused. Each refusal is
/// typed so a caller can tell a lossless format it should
/// retry linear from geometry it must fix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IOSurfaceAllocError {
    /// A lossless-compressed format. Refused at allocation
    /// so the caller takes its linear retry instead of
    /// receiving blank tiles.
    LosslessUnsupported { pixel_format: u32 },
    /// A format outside the linear set this runtime
    /// allocates.
    UnknownFormat { pixel_format: u32 },
    /// Zero width or height.
    InvalidGeometry { width: usize, height: usize },
    /// The caller's bytes-per-element does not match the
    /// format's first plane.
    BytesPerElementMismatch {
        pixel_format: u32,
        expected: usize,
        got: usize,
    },
    /// The geometry's byte size overflows `usize`.
    Overflow {
        width: usize,
        height: usize,
        bytes_per_element: usize,
    },
}

impl IOSurfaceAllocError {
    /// True for the lossless refusal: the one a caller
    /// answers by retrying the same geometry in a linear
    /// format.
    pub fn is_lossless_refusal(&self) -> bool {
        matches!(self, Self::LosslessUnsupported { .. })
    }

    /// The `IOReturn` a user-client caller surfaces for
    /// this refusal.
    pub fn io_return(&self) -> i32 {
        match self {
            Self::LosslessUnsupported { .. } | Self::UnknownFormat { .. } => IO_RETURN_UNSUPPORTED,
            Self::InvalidGeometry { .. } | Self::BytesPerElementMismatch { .. } => {
                IO_RETURN_BAD_ARGUMENT
            }
            Self::Overflow { .. } => IO_RETURN_NO_MEMORY,
        }
    }
}

impl std::fmt::Display for IOSurfaceAllocError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::LosslessUnsupported { pixel_format } => write!(
                f,
                "lossless IOSurface format {:#010x} is not supported; retry with a linear format",
                pixel_format
            ),
            Self::UnknownFormat { pixel_format } => {
                write!(f, "unknown IOSurface format {:#010x}", pixel_format)
            }
            Self::InvalidGeometry { width, height } => {
                write!(f, "invalid IOSurface geometry {}x{}", width, height)
            }
            Self::BytesPerElementMismatch {
                pixel_format,
                expected,
                got,
            } => write!(
                f,
                "IOSurface format {:#010x} takes {} bytes per element, got {}",
                pixel_format, expected, got
            ),
            Self::Overflow {
                width,
                height,
                bytes_per_element,
            } => write!(
                f,
                "IOSurface geometry {}x{} at {} bytes per element overflows",
                width, height, bytes_per_element
            ),
        }
    }
}

impl std::error::Error for IOSurfaceAllocError {}

/// Plane geometry of a linear format as
/// (width, height, bytes-per-element) per plane. `420v`
/// and `x420` carry full-resolution luma and
/// half-resolution chroma (rounded up), with the
/// bytes-per-texel metal-compat's `BiplanarFormat` gives
/// them (R8/RG8 and R16/RG16).
fn iosurface_plane_specs(
    pixel_format: u32,
    width: usize,
    height: usize,
) -> Vec<(usize, usize, usize)> {
    match pixel_format {
        IOSURFACE_FORMAT_BGRA | IOSURFACE_FORMAT_RGBA => vec![(width, height, 4)],
        IOSURFACE_FORMAT_RGHA => vec![(width, height, IOSURFACE_RGHA_BYTES_PER_PIXEL)],
        IOSURFACE_FORMAT_420V => vec![
            (width, height, 1),
            (width.div_ceil(2), height.div_ceil(2), 2),
        ],
        IOSURFACE_FORMAT_X420 => vec![
            (width, height, 2),
            (width.div_ceil(2), height.div_ceil(2), 4),
        ],
        _ => Vec::new(),
    }
}

/// Allocate a surface of `width`×`height` in
/// `pixel_format`. `bytes_per_element` is the first
/// plane's bytes per element and must match the format.
///
/// The format is classified first: a lossless format is
/// refused with [`IOSurfaceAllocError::LosslessUnsupported`]
/// and an unknown one with
/// [`IOSurfaceAllocError::UnknownFormat`], before geometry
/// is considered, so the refusal lands at the point where
/// the caller can still choose a linear format. A linear
/// allocation carries 64-byte aligned bytes-per-row and
/// plane offsets, computed with the alignment helpers
/// above under checked arithmetic.
pub fn iosurface_allocate(
    width: usize,
    height: usize,
    pixel_format: u32,
    bytes_per_element: usize,
) -> Result<IOSurfaceAllocation, IOSurfaceAllocError> {
    match classify_iosurface_format(pixel_format) {
        IOSurfaceFormatClass::Lossless => {
            return Err(IOSurfaceAllocError::LosslessUnsupported { pixel_format });
        }
        IOSurfaceFormatClass::Unknown => {
            return Err(IOSurfaceAllocError::UnknownFormat { pixel_format });
        }
        IOSurfaceFormatClass::Linear => {}
    }
    if width == 0 || height == 0 {
        return Err(IOSurfaceAllocError::InvalidGeometry { width, height });
    }
    let specs = iosurface_plane_specs(pixel_format, width, height);
    let Some(&(_, _, expected_bpe)) = specs.first() else {
        // Unreachable while classification and the plane
        // table name the same linear set; refuse typed
        // rather than guess geometry if they drift.
        return Err(IOSurfaceAllocError::UnknownFormat { pixel_format });
    };
    if bytes_per_element != expected_bpe {
        return Err(IOSurfaceAllocError::BytesPerElementMismatch {
            pixel_format,
            expected: expected_bpe,
            got: bytes_per_element,
        });
    }
    let overflow = IOSurfaceAllocError::Overflow {
        width,
        height,
        bytes_per_element,
    };
    let mut planes = Vec::with_capacity(specs.len());
    let mut offset = 0usize;
    for (index, (plane_width, plane_height, plane_bpe)) in specs.into_iter().enumerate() {
        // Prove the alignment helpers cannot overflow before
        // calling them: both add the 63 mask internally.
        let raw_row = plane_width.checked_mul(plane_bpe).ok_or(overflow)?;
        raw_row.checked_add(IOSURFACE_ALIGN_MASK).ok_or(overflow)?;
        offset.checked_add(IOSURFACE_ALIGN_MASK).ok_or(overflow)?;
        let bytes_per_row = iosurface_bytes_per_row(plane_width, plane_bpe);
        let size = bytes_per_row.checked_mul(plane_height).ok_or(overflow)?;
        let plane_offset = iosurface_plane_offset(offset);
        let end = plane_offset.checked_add(size).ok_or(overflow)?;
        planes.push(IOSurfacePlane {
            index,
            width: plane_width,
            height: plane_height,
            bytes_per_element: plane_bpe,
            bytes_per_row,
            offset: plane_offset,
            size,
        });
        offset = end;
    }
    Ok(IOSurfaceAllocation {
        width,
        height,
        pixel_format,
        planes,
        total_size: offset,
    })
}

/// Why a front buffer was refused at scanout. Each refusal
/// is typed so the present path can drop the frame and keep
/// the previous one instead of reading past the allocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IOSurfaceFrontBufferError {
    /// Zero width or height.
    InvalidGeometry { width: usize, height: usize },
    /// The surface is planar; scanout takes one plane.
    Planar { plane_count: usize },
    /// The surface element is not 1×1 (a blocked or
    /// subsampled element layout scanout does not walk).
    ElementNot1x1 {
        element_width: usize,
        element_height: usize,
    },
    /// `bytes_per_row` does not cover one visible row.
    RowTooNarrow {
        bytes_per_row: usize,
        required: usize,
    },
    /// The final visible row runs past `alloc_size`.
    Truncated { needed: usize, alloc_size: usize },
    /// The geometry's byte size overflows `usize`.
    Overflow {
        width: usize,
        height: usize,
        bytes_per_element: usize,
        bytes_per_row: usize,
    },
}

impl IOSurfaceFrontBufferError {
    /// The `IOReturn` a user-client caller surfaces for
    /// this refusal.
    pub fn io_return(&self) -> i32 {
        match self {
            Self::Overflow { .. } => IO_RETURN_NO_MEMORY,
            _ => IO_RETURN_BAD_ARGUMENT,
        }
    }
}

impl std::fmt::Display for IOSurfaceFrontBufferError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidGeometry { width, height } => {
                write!(f, "invalid front-buffer geometry {}x{}", width, height)
            }
            Self::Planar { plane_count } => {
                write!(f, "front buffer has {} planes; scanout takes one", plane_count)
            }
            Self::ElementNot1x1 {
                element_width,
                element_height,
            } => write!(
                f,
                "front-buffer element is {}x{}; scanout takes 1x1",
                element_width, element_height
            ),
            Self::RowTooNarrow {
                bytes_per_row,
                required,
            } => write!(
                f,
                "front-buffer bytes_per_row {} does not cover a {}-byte row",
                bytes_per_row, required
            ),
            Self::Truncated { needed, alloc_size } => write!(
                f,
                "front buffer needs {} bytes for its final row; allocation is {}",
                needed, alloc_size
            ),
            Self::Overflow {
                width,
                height,
                bytes_per_element,
                bytes_per_row,
            } => write!(
                f,
                "front-buffer geometry {}x{} at {} bytes per element, {} per row, overflows",
                width, height, bytes_per_element, bytes_per_row
            ),
        }
    }
}

impl std::error::Error for IOSurfaceFrontBufferError {}

/// A front buffer that passed scanout validation: the
/// visible-row geometry the present path may read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IOSurfaceFrontBuffer {
    pub width: usize,
    pub height: usize,
    pub bytes_per_element: usize,
    pub bytes_per_row: usize,
    /// Bytes of one visible row: `width * bytes_per_element`.
    pub visible_row_bytes: usize,
    /// Bytes through the end of the final visible row:
    /// `(height - 1) * bytes_per_row + visible_row_bytes`.
    /// This is the extent scanout reads; row padding after
    /// the final row is not required to exist.
    pub visible_bytes: usize,
}

/// Validate a surface as a scanout front buffer: non-planar,
/// 1×1 element, `bytes_per_row` covers `width *
/// bytes_per_element`, and the final visible row fits
/// within `alloc_size`. All arithmetic is checked, so a
/// geometry whose byte size overflows is refused typed
/// rather than wrapping into a small in-bounds extent.
#[allow(clippy::too_many_arguments)]
pub fn iosurface_validate_front_buffer(
    width: usize,
    height: usize,
    plane_count: usize,
    element_width: usize,
    element_height: usize,
    bytes_per_element: usize,
    bytes_per_row: usize,
    alloc_size: usize,
) -> Result<IOSurfaceFrontBuffer, IOSurfaceFrontBufferError> {
    if width == 0 || height == 0 {
        return Err(IOSurfaceFrontBufferError::InvalidGeometry { width, height });
    }
    if plane_count != 1 {
        return Err(IOSurfaceFrontBufferError::Planar { plane_count });
    }
    if element_width != 1 || element_height != 1 {
        return Err(IOSurfaceFrontBufferError::ElementNot1x1 {
            element_width,
            element_height,
        });
    }
    let overflow = IOSurfaceFrontBufferError::Overflow {
        width,
        height,
        bytes_per_element,
        bytes_per_row,
    };
    let visible_row_bytes = width.checked_mul(bytes_per_element).ok_or(overflow)?;
    if bytes_per_row < visible_row_bytes {
        return Err(IOSurfaceFrontBufferError::RowTooNarrow {
            bytes_per_row,
            required: visible_row_bytes,
        });
    }
    let visible_bytes = (height - 1)
        .checked_mul(bytes_per_row)
        .and_then(|rows| rows.checked_add(visible_row_bytes))
        .ok_or(overflow)?;
    if visible_bytes > alloc_size {
        return Err(IOSurfaceFrontBufferError::Truncated {
            needed: visible_bytes,
            alloc_size,
        });
    }
    Ok(IOSurfaceFrontBuffer {
        width,
        height,
        bytes_per_element,
        bytes_per_row,
        visible_row_bytes,
        visible_bytes,
    })
}

/// Validate an allocated surface as a scanout front buffer
/// against the `alloc_size` bytes backing it. Allocations
/// from [`iosurface_allocate`] carry 1×1 elements, so the
/// element check is structural here; the plane, row, and
/// final-row checks are the live ones.
pub fn iosurface_validate_allocation_front_buffer(
    allocation: &IOSurfaceAllocation,
    alloc_size: usize,
) -> Result<IOSurfaceFrontBuffer, IOSurfaceFrontBufferError> {
    let plane = allocation.plane(0);
    iosurface_validate_front_buffer(
        allocation.width,
        allocation.height,
        allocation.plane_count(),
        1,
        1,
        plane.map_or(0, |p| p.bytes_per_element),
        plane.map_or(0, |p| p.bytes_per_row),
        alloc_size,
    )
}

/// Decode one IEEE 754 half-float bit pattern to `f32`.
/// Subnormals, infinities, and NaNs decode per the format;
/// the conversion to a display byte decides their fate.
pub fn iosurface_half_to_f32(bits: u16) -> f32 {
    let sign = (bits >> 15) & 1;
    let exponent = (bits >> 10) & 0x1f;
    let mantissa = bits & 0x3ff;
    let value = if exponent == 0x1f {
        if mantissa == 0 {
            f32::INFINITY
        } else {
            f32::NAN
        }
    } else if exponent == 0 {
        // Subnormal (or zero): mantissa / 1024 * 2^-14.
        (mantissa as f32) * (1.0 / 16_777_216.0)
    } else {
        (1.0 + mantissa as f32 / 1024.0) * f32::powi(2.0, exponent as i32 - 15)
    };
    if sign == 1 {
        -value
    } else {
        value
    }
}

/// One half-float channel as an opaque-display byte: NaN
/// reads as 0, values clamp to [0, 1] (HDR headroom above
/// 1.0 saturates, negatives floor), and the clamped value
/// scales by 255 rounded to nearest.
pub fn iosurface_half_to_unorm8(bits: u16) -> u8 {
    let value = iosurface_half_to_f32(bits);
    if value.is_nan() || value <= 0.0 {
        return 0;
    }
    if value >= 1.0 {
        return 255;
    }
    (value * 255.0 + 0.5) as u8
}

/// Read one half-float channel from `bytes` at `offset`.
/// The two bytes are copied out before decoding, so the
/// read is safe at any alignment: scanout rows are not
/// guaranteed half-aligned, and an unaligned `__fp16` load
/// is exactly what this avoids. Callers pass offsets the
/// front-buffer validation already proved in bounds.
fn iosurface_read_half(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

/// Convert one `RGhA` pixel (four little-endian halves,
/// R, G, B, A) to an opaque RGBA8 pixel. The panel link
/// is opaque, so alpha is forced to 255 whatever the
/// surface stored.
pub fn iosurface_rgba16f_pixel_to_rgba8(pixel: &[u8; IOSURFACE_RGHA_BYTES_PER_PIXEL]) -> [u8; 4] {
    [
        iosurface_half_to_unorm8(iosurface_read_half(pixel, 0)),
        iosurface_half_to_unorm8(iosurface_read_half(pixel, 2)),
        iosurface_half_to_unorm8(iosurface_read_half(pixel, 4)),
        255,
    ]
}

/// Convert a validated `RGhA` front buffer to tightly
/// packed RGBA8 rows in `dst` (`width * height * 4`
/// bytes). The source is validated first, against its own
/// length as the allocation size, so a truncated or
/// narrow-row buffer is refused typed and `dst` is left
/// untouched. Source reads go through byte copies, never
/// aligned half loads.
pub fn iosurface_convert_rgba16f_to_rgba8(
    src: &[u8],
    width: usize,
    height: usize,
    bytes_per_row: usize,
    dst: &mut [u8],
) -> Result<(), IOSurfaceFrontBufferError> {
    let front = iosurface_validate_front_buffer(
        width,
        height,
        1,
        1,
        1,
        IOSURFACE_RGHA_BYTES_PER_PIXEL,
        bytes_per_row,
        src.len(),
    )?;
    let dst_row = front.width * 4;
    debug_assert!(dst.len() >= dst_row * front.height);
    for y in 0..front.height {
        let src_row = y * front.bytes_per_row;
        for x in 0..front.width {
            let at = src_row + x * IOSURFACE_RGHA_BYTES_PER_PIXEL;
            let mut pixel = [0u8; IOSURFACE_RGHA_BYTES_PER_PIXEL];
            pixel.copy_from_slice(&src[at..at + IOSURFACE_RGHA_BYTES_PER_PIXEL]);
            let out = y * dst_row + x * 4;
            dst[out..out + 4].copy_from_slice(&iosurface_rgba16f_pixel_to_rgba8(&pixel));
        }
    }
    Ok(())
}

/// How long a shader-read-only import waits for the
/// writers in its snapshot before proceeding with a
/// recorded timeout. The oracle bounds the wait at
/// 500 ms (`docs/reference/idroid.md`, round 29): long
/// enough for a submitted render pass to land, short
/// enough that a writer that never completes cannot
/// stall the importer.
pub const IOSURFACE_IMPORT_WAIT_TIMEOUT: Duration = Duration::from_millis(500);

/// A GPU context identity for writer registration and
/// imports. Writers and importers name their context so
/// an import can tell its own context's submissions
/// (already ordered by that context's queue) from
/// another context's (the ones an import must order
/// against).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct IOSurfaceContextId(pub u64);

/// One registered writer submission on a surface: the
/// context that submitted it and its per-surface
/// submission sequence. Sequences increase monotonically
/// per surface and are never reused, so a reference
/// names one submission for the surface's lifetime.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct IOSurfaceWriterRef {
    pub context: IOSurfaceContextId,
    pub sequence: u64,
}

/// What an import will do with the surface. Only a
/// shader-read-only import (sampling a view of the
/// surface) orders against other contexts' writers: it
/// reads contents another context may still be
/// producing. A read-write import is itself a writer
/// and is ordered by its own queue, so it does not
/// wait.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IOSurfaceImportUsage {
    ShaderReadOnly,
    ReadWrite,
}

/// How a shader-read-only import's ordering wait
/// resolved. The outcome is recorded on every import,
/// including the timeout case, so a caller (and its
/// log) can tell a view created over completed writes
/// from one created after the bound expired with
/// writers still pending.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IOSurfaceImportOutcome {
    /// The snapshot held no pending writer from another
    /// context; the import continued at once.
    NoExternalWriters,
    /// Every writer in the snapshot completed inside
    /// the bound.
    Waited { writers: usize, waited: Duration },
    /// The bound expired with writers still pending.
    /// The view is still created (the wait is bounded,
    /// never a stall), and `pending` names the writers
    /// that had not completed.
    TimedOut {
        writers: usize,
        pending: Vec<IOSurfaceWriterRef>,
        waited: Duration,
    },
    /// The import usage does not order against writers.
    NotShaderReadOnly,
}

impl IOSurfaceImportOutcome {
    /// True when the bound expired with writers pending.
    pub fn timed_out(&self) -> bool {
        matches!(self, Self::TimedOut { .. })
    }

    /// True when the import waited on a non-empty
    /// snapshot, whether the writers completed or the
    /// bound expired.
    pub fn waited_for_writers(&self) -> bool {
        matches!(self, Self::Waited { .. } | Self::TimedOut { .. })
    }
}

/// A created import view: the token a shader-read-only
/// (or read-write) import produces once its ordering
/// wait resolves. It carries the importing context, the
/// usage, a per-surface import sequence, and the
/// surface geometry the view was created over. The GPU
/// submission wiring that turns this token into a
/// device view is the parent publish step; the ordering
/// guarantee this slice makes is that the token exists
/// only after the wait resolved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IOSurfaceImportView {
    pub context: IOSurfaceContextId,
    pub usage: IOSurfaceImportUsage,
    pub import_sequence: u64,
    pub width: usize,
    pub height: usize,
    pub pixel_format: u32,
}

/// One import: the created view and how its ordering
/// wait resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IOSurfaceImport {
    pub view: IOSurfaceImportView,
    pub outcome: IOSurfaceImportOutcome,
}

/// Counters a surface's writer registry keeps over its
/// lifetime: imports taken, imports that waited and
/// completed, imports whose bound expired, and writer
/// submissions registered and completed. The timeout
/// count is the recorded timeout outcome at registry
/// level; the per-import detail rides on
/// [`IOSurfaceImportOutcome`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct IOSurfaceImportStats {
    pub imports: u64,
    pub imports_waited: u64,
    pub import_timeouts: u64,
    pub writers_registered: u64,
    pub writers_completed: u64,
}

/// Completion state of one writer submission, shared
/// between the registry and any import snapshot that
/// captured it. Completion is modeled abstractly: the
/// registry signals the cell when the submission
/// completes, so host tests drive completion without a
/// GPU, and the GPU wiring signals the same cell from
/// its queue-completion path.
struct IOSurfaceWriterCompletion {
    complete: Mutex<bool>,
    signaled: Condvar,
}

impl IOSurfaceWriterCompletion {
    fn new() -> Self {
        Self {
            complete: Mutex::new(false),
            signaled: Condvar::new(),
        }
    }

    fn signal(&self) {
        let mut complete = self.complete.lock().unwrap();
        *complete = true;
        self.signaled.notify_all();
    }

    fn is_complete(&self) -> bool {
        *self.complete.lock().unwrap()
    }

    /// Block until the submission completes or `deadline`
    /// passes; returns whether it completed. The wait
    /// holds only this cell's lock, never the registry
    /// lock.
    fn wait_until(&self, deadline: Instant) -> bool {
        let mut complete = self.complete.lock().unwrap();
        loop {
            if *complete {
                return true;
            }
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            let (guard, _) = self
                .signaled
                .wait_timeout(complete, deadline - now)
                .unwrap();
            complete = guard;
        }
    }
}

struct IOSurfaceWriterRegistryInner {
    next_writer_sequence: u64,
    /// Pending submissions only: completing a writer
    /// removes its entry, so the map is exactly the set
    /// a new snapshot can wait on. A snapshot clones the
    /// completion cells, so an entry removed after the
    /// snapshot still resolves the snapshot's wait.
    pending: HashMap<IOSurfaceWriterRef, Arc<IOSurfaceWriterCompletion>>,
    next_import_sequence: u64,
    imports_in_flight: usize,
    stats: IOSurfaceImportStats,
}

/// The per-surface writer registry: which contexts have
/// writer submissions outstanding on this surface, and
/// whether each has completed. A shader-read-only
/// import snapshots the pending writers of other
/// contexts under the registry lock, releases the lock,
/// and waits on the snapshot's completion cells; a
/// writer registered after the snapshot is not in it
/// and does not block the import.
pub struct IOSurfaceWriterRegistry {
    inner: Mutex<IOSurfaceWriterRegistryInner>,
}

impl Default for IOSurfaceWriterRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl IOSurfaceWriterRegistry {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(IOSurfaceWriterRegistryInner {
                next_writer_sequence: 0,
                pending: HashMap::new(),
                next_import_sequence: 0,
                imports_in_flight: 0,
                stats: IOSurfaceImportStats::default(),
            }),
        }
    }

    /// Register a writer submission from `context` and
    /// return its reference. The submission is pending
    /// until [`complete_writer`](Self::complete_writer)
    /// signals it; imports that snapshot after this call
    /// order against it, imports already waiting do not.
    pub fn register_writer(&self, context: IOSurfaceContextId) -> IOSurfaceWriterRef {
        let mut inner = self.inner.lock().unwrap();
        let writer = IOSurfaceWriterRef {
            context,
            sequence: inner.next_writer_sequence,
        };
        inner.next_writer_sequence += 1;
        inner
            .pending
            .insert(writer, Arc::new(IOSurfaceWriterCompletion::new()));
        inner.stats.writers_registered += 1;
        writer
    }

    /// Signal a writer submission complete: remove it
    /// from the pending set and wake every import
    /// waiting on it. Returns false when the reference
    /// names no pending submission (unknown, or already
    /// completed).
    pub fn complete_writer(&self, writer: IOSurfaceWriterRef) -> bool {
        let completion = {
            let mut inner = self.inner.lock().unwrap();
            let removed = inner.pending.remove(&writer);
            if removed.is_some() {
                inner.stats.writers_completed += 1;
            }
            removed
        };
        match completion {
            Some(completion) => {
                completion.signal();
                true
            }
            None => false,
        }
    }

    /// The pending writer submissions, in submission
    /// order.
    pub fn pending_writers(&self) -> Vec<IOSurfaceWriterRef> {
        let inner = self.inner.lock().unwrap();
        let mut writers: Vec<IOSurfaceWriterRef> = inner.pending.keys().copied().collect();
        writers.sort_by_key(|writer| writer.sequence);
        writers
    }

    /// How many writer submissions are pending.
    pub fn pending_writer_count(&self) -> usize {
        self.inner.lock().unwrap().pending.len()
    }

    /// How many shader-read-only imports have taken
    /// their snapshot and not yet finished waiting. An
    /// import counts from the moment its snapshot is
    /// taken, so a writer registered while this is
    /// non-zero for that import is a late writer for it.
    pub fn imports_in_flight(&self) -> usize {
        self.inner.lock().unwrap().imports_in_flight
    }

    /// The registry's lifetime counters.
    pub fn stats(&self) -> IOSurfaceImportStats {
        self.inner.lock().unwrap().stats
    }

    /// Begin an import that does not wait: assign its
    /// import sequence and count it.
    fn begin_import(&self) -> u64 {
        let mut inner = self.inner.lock().unwrap();
        let sequence = inner.next_import_sequence;
        inner.next_import_sequence += 1;
        inner.stats.imports += 1;
        sequence
    }

    /// Begin a shader-read-only import: assign its
    /// import sequence, snapshot the pending writers of
    /// contexts other than `importer` in submission
    /// order, and mark the import in flight. The
    /// registry lock is released when this returns; the
    /// wait runs on the snapshot's completion cells.
    fn begin_shader_read_import(
        &self,
        importer: IOSurfaceContextId,
    ) -> (
        u64,
        Vec<(IOSurfaceWriterRef, Arc<IOSurfaceWriterCompletion>)>,
    ) {
        let mut inner = self.inner.lock().unwrap();
        let sequence = inner.next_import_sequence;
        inner.next_import_sequence += 1;
        inner.stats.imports += 1;
        inner.imports_in_flight += 1;
        let mut snapshot: Vec<(IOSurfaceWriterRef, Arc<IOSurfaceWriterCompletion>)> = inner
            .pending
            .iter()
            .filter(|(writer, _)| writer.context != importer)
            .map(|(writer, completion)| (*writer, Arc::clone(completion)))
            .collect();
        snapshot.sort_by_key(|(writer, _)| writer.sequence);
        (sequence, snapshot)
    }

    /// Finish a shader-read-only import: clear its
    /// in-flight mark and record the outcome in the
    /// lifetime counters.
    fn finish_shader_read_import(&self, outcome: &IOSurfaceImportOutcome) {
        let mut inner = self.inner.lock().unwrap();
        inner.imports_in_flight -= 1;
        match outcome {
            IOSurfaceImportOutcome::Waited { .. } => inner.stats.imports_waited += 1,
            IOSurfaceImportOutcome::TimedOut { .. } => inner.stats.import_timeouts += 1,
            IOSurfaceImportOutcome::NoExternalWriters
            | IOSurfaceImportOutcome::NotShaderReadOnly => {}
        }
    }
}

/// A surface: its allocation geometry, its pixel
/// storage, and its writer registry. Contexts share
/// one `IOSurface` (typically behind an `Arc`): a
/// writer context takes [`lock_for_write`](Self::lock_for_write),
/// which records its submission in the registry, writes
/// pixels through the lock, and unlocks to complete the
/// submission; an importing context takes
/// [`import_for_read`](Self::import_for_read), which
/// orders its read against the writers other contexts
/// had already submitted when the import started, then
/// snapshots the pixels those writers produced.
pub struct IOSurface {
    allocation: IOSurfaceAllocation,
    writers: IOSurfaceWriterRegistry,
    /// Backing bytes, `allocation.total_size` long,
    /// zero-filled at creation. The storage lock is
    /// held only for the duration of one pixel copy, in
    /// either direction: the ordering wait, not the
    /// storage lock, is what keeps a reader from
    /// sampling a surface mid-write, and a reader whose
    /// wait timed out still snapshots current contents
    /// instead of stalling behind an open write lock.
    pixels: Mutex<Vec<u8>>,
}

impl IOSurface {
    pub fn new(allocation: IOSurfaceAllocation) -> Self {
        let pixels = vec![0u8; allocation.total_size];
        Self {
            allocation,
            writers: IOSurfaceWriterRegistry::new(),
            pixels: Mutex::new(pixels),
        }
    }

    /// The surface's allocation geometry.
    pub fn allocation(&self) -> &IOSurfaceAllocation {
        &self.allocation
    }

    /// The surface's writer registry.
    pub fn writer_registry(&self) -> &IOSurfaceWriterRegistry {
        &self.writers
    }

    /// Register a writer submission from `context`; see
    /// [`IOSurfaceWriterRegistry::register_writer`].
    pub fn register_writer(&self, context: IOSurfaceContextId) -> IOSurfaceWriterRef {
        self.writers.register_writer(context)
    }

    /// Signal a writer submission complete; see
    /// [`IOSurfaceWriterRegistry::complete_writer`].
    pub fn complete_writer(&self, writer: IOSurfaceWriterRef) -> bool {
        self.writers.complete_writer(writer)
    }

    /// Lock the surface for writing from `context`:
    /// record a writer submission in the registry and
    /// return the lock that writes through it. This is
    /// the surface write path the registry hooks:
    /// writer begin is lock acquisition, writer end is
    /// [`IOSurfaceWriteLock::unlock`] (dropping the
    /// lock without unlocking also completes the
    /// submission, so an abandoned lock cannot wedge
    /// imports past their bound).
    pub fn lock_for_write(&self, context: IOSurfaceContextId) -> IOSurfaceWriteLock<'_> {
        IOSurfaceWriteLock {
            surface: self,
            writer: self.writers.register_writer(context),
            finished: false,
        }
    }

    /// Import the surface for reading by `context` with
    /// the default bounded wait
    /// ([`IOSURFACE_IMPORT_WAIT_TIMEOUT`]): order the
    /// read against recorded external writers, then
    /// snapshot the pixels.
    pub fn import_for_read(&self, context: IOSurfaceContextId) -> IOSurfaceReadImport {
        self.import_for_read_with_timeout(context, IOSURFACE_IMPORT_WAIT_TIMEOUT)
    }

    /// Import the surface for reading by `context`,
    /// waiting at most `timeout` for ordering. The
    /// snapshot is taken after the wait resolves, so on
    /// a completed wait it holds the pixels the waited
    /// writers wrote; on timeout it holds the surface's
    /// current contents and the outcome records the
    /// timeout.
    pub fn import_for_read_with_timeout(
        &self,
        context: IOSurfaceContextId,
        timeout: Duration,
    ) -> IOSurfaceReadImport {
        let import = self.import_with_timeout(context, IOSurfaceImportUsage::ShaderReadOnly, timeout);
        let pixels = self.pixels.lock().unwrap().clone();
        IOSurfaceReadImport { import, pixels }
    }

    /// Import the surface for `context` with the default
    /// bounded wait ([`IOSURFACE_IMPORT_WAIT_TIMEOUT`]).
    pub fn import(
        &self,
        context: IOSurfaceContextId,
        usage: IOSurfaceImportUsage,
    ) -> IOSurfaceImport {
        self.import_with_timeout(context, usage, IOSURFACE_IMPORT_WAIT_TIMEOUT)
    }

    /// Import the surface shader-read-only for `context`
    /// with the default bounded wait.
    pub fn import_shader_read_only(&self, context: IOSurfaceContextId) -> IOSurfaceImport {
        self.import(context, IOSurfaceImportUsage::ShaderReadOnly)
    }

    /// Import the surface for `context`, waiting at most
    /// `timeout` for ordering.
    ///
    /// A shader-read-only import snapshots the writers
    /// other contexts have already registered, releases
    /// the registry lock, and waits for those
    /// submissions before creating the view. With no
    /// recorded external writer it continues at once. A
    /// writer registered after the snapshot does not
    /// block the import: ordering covers writes
    /// submitted before the import, not writes submitted
    /// after it. If the bound expires with writers
    /// pending, the view is still created and the
    /// outcome records the timeout and the pending
    /// writers. A read-write import does not wait.
    pub fn import_with_timeout(
        &self,
        context: IOSurfaceContextId,
        usage: IOSurfaceImportUsage,
        timeout: Duration,
    ) -> IOSurfaceImport {
        let started = Instant::now();
        if usage != IOSurfaceImportUsage::ShaderReadOnly {
            let import_sequence = self.writers.begin_import();
            return IOSurfaceImport {
                view: self.make_view(context, usage, import_sequence),
                outcome: IOSurfaceImportOutcome::NotShaderReadOnly,
            };
        }
        let (import_sequence, snapshot) = self.writers.begin_shader_read_import(context);
        // The registry lock is released here: the wait
        // below runs on the snapshot's completion cells,
        // so registering or completing writers proceeds
        // while this import waits.
        let outcome = if snapshot.is_empty() {
            IOSurfaceImportOutcome::NoExternalWriters
        } else {
            let deadline = started.checked_add(timeout).unwrap_or(started);
            for (_, completion) in &snapshot {
                completion.wait_until(deadline);
            }
            let pending: Vec<IOSurfaceWriterRef> = snapshot
                .iter()
                .filter(|(_, completion)| !completion.is_complete())
                .map(|(writer, _)| *writer)
                .collect();
            let waited = started.elapsed();
            if pending.is_empty() {
                IOSurfaceImportOutcome::Waited {
                    writers: snapshot.len(),
                    waited,
                }
            } else {
                IOSurfaceImportOutcome::TimedOut {
                    writers: snapshot.len(),
                    pending,
                    waited,
                }
            }
        };
        self.writers.finish_shader_read_import(&outcome);
        IOSurfaceImport {
            view: self.make_view(context, usage, import_sequence),
            outcome,
        }
    }

    fn make_view(
        &self,
        context: IOSurfaceContextId,
        usage: IOSurfaceImportUsage,
        import_sequence: u64,
    ) -> IOSurfaceImportView {
        IOSurfaceImportView {
            context,
            usage,
            import_sequence,
            width: self.allocation.width,
            height: self.allocation.height,
            pixel_format: self.allocation.pixel_format,
        }
    }
}

/// A write lock on a surface, from
/// [`IOSurface::lock_for_write`]. Holding the lock
/// means the registry records this submission as a
/// pending writer: shader-read-only imports from other
/// contexts order against it until it completes.
/// Pixel copies take the storage lock briefly per
/// copy; the lock itself is the ordering record, not a
/// held storage guard.
pub struct IOSurfaceWriteLock<'a> {
    surface: &'a IOSurface,
    writer: IOSurfaceWriterRef,
    finished: bool,
}

impl IOSurfaceWriteLock<'_> {
    /// The recorded writer submission this lock holds.
    pub fn writer(&self) -> IOSurfaceWriterRef {
        self.writer
    }

    /// Copy `bytes` into the surface at `offset`.
    /// Returns false, copying nothing, when the range
    /// falls outside the allocation.
    pub fn write(&self, offset: usize, bytes: &[u8]) -> bool {
        let mut pixels = self.surface.pixels.lock().unwrap();
        let Some(end) = offset.checked_add(bytes.len()) else {
            return false;
        };
        if end > pixels.len() {
            return false;
        }
        pixels[offset..end].copy_from_slice(bytes);
        true
    }

    /// Unlock: complete the recorded submission and
    /// wake imports waiting on it. Returns whether the
    /// submission was still pending.
    pub fn unlock(mut self) -> bool {
        self.finished = true;
        self.surface.complete_writer(self.writer)
    }
}

impl Drop for IOSurfaceWriteLock<'_> {
    fn drop(&mut self) {
        if !self.finished {
            self.surface.complete_writer(self.writer);
        }
    }
}

/// One import for reading: the import (view token and
/// ordering outcome) and the pixel snapshot taken
/// after the wait resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IOSurfaceReadImport {
    pub import: IOSurfaceImport,
    pub pixels: Vec<u8>,
}

/// One registered device: name, IOKit class, string properties,
/// and its place in the tree.
#[derive(Debug, Clone)]
pub struct IOService {
    pub name: String,
    pub class_name: String,
    pub properties: HashMap<String, String>,
    pub parent: Option<String>,
    pub children: Vec<String>,
}

impl IOService {
    pub fn new(name: &str, class_name: &str) -> Self {
        Self {
            name: name.to_string(),
            class_name: class_name.to_string(),
            properties: HashMap::new(),
            parent: None,
            children: Vec::new(),
        }
    }

    pub fn set_property(&mut self, key: &str, value: &str) {
        self.properties.insert(key.to_string(), value.to_string());
    }

    pub fn property(&self, key: &str) -> Option<&str> {
        self.properties.get(key).map(|s| s.as_str())
    }
}

/// The registry: services by name, in registration order.
#[derive(Debug, Default)]
pub struct IORegistry {
    services: HashMap<String, IOService>,
    order: Vec<String>,
}

impl IORegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a service. Registering the same name twice
    /// replaces the first entry but keeps its position.
    pub fn register(&mut self, service: IOService) {
        if !self.services.contains_key(&service.name) {
            self.order.push(service.name.clone());
        }
        self.services.insert(service.name.clone(), service);
    }

    /// Register a service as a child of an existing parent.
    /// Returns false when the parent is not registered.
    pub fn register_child(&mut self, parent: &str, mut service: IOService) -> bool {
        if !self.services.contains_key(parent) {
            return false;
        }
        service.parent = Some(parent.to_string());
        let name = service.name.clone();
        self.register(service);
        if let Some(p) = self.services.get_mut(parent) {
            if !p.children.contains(&name) {
                p.children.push(name);
            }
        }
        true
    }

    /// Look a service up by name.
    pub fn find_service(&self, name: &str) -> Option<&IOService> {
        self.services.get(name)
    }

    /// Mutable lookup by name.
    pub fn find_service_mut(&mut self, name: &str) -> Option<&mut IOService> {
        self.services.get_mut(name)
    }

    /// Every service whose IOKit class matches, in
    /// registration order.
    pub fn find_by_class(&self, class_name: &str) -> Vec<&IOService> {
        self.order
            .iter()
            .filter_map(|name| self.services.get(name))
            .filter(|s| s.class_name == class_name)
            .collect()
    }

    /// The children of a service, in registration order.
    pub fn children_of(&self, name: &str) -> Vec<&IOService> {
        let Some(service) = self.services.get(name) else {
            return Vec::new();
        };
        service
            .children
            .iter()
            .filter_map(|child| self.services.get(child))
            .collect()
    }

    /// Remove a service and detach it from its parent. Its
    /// children stay registered, orphaned.
    pub fn remove(&mut self, name: &str) -> Option<IOService> {
        let removed = self.services.remove(name)?;
        self.order.retain(|n| n != name);
        if let Some(parent) = removed.parent.as_deref() {
            if let Some(p) = self.services.get_mut(parent) {
                p.children.retain(|c| c != name);
            }
        }
        Some(removed)
    }

    /// How many services are registered.
    pub fn service_count(&self) -> usize {
        self.services.len()
    }

    /// Service names in registration order.
    pub fn service_names(&self) -> &[String] {
        &self.order
    }

    /// The published network stack service, when present.
    pub fn network_stack(&self) -> Option<&IOService> {
        self.find_by_class(IO_NETWORK_STACK_CLASS).into_iter().next()
    }

    /// Publish `IONetworkStack` under `IOResources`, the shape
    /// the kernel publishes at boot so InterfaceNamer can name
    /// interfaces at once. Skipped (returns false) when the
    /// registry already holds a network stack.
    pub fn publish_network_stack(&mut self) -> bool {
        if self.network_stack().is_some() {
            return false;
        }
        if self.find_service(IO_RESOURCES_CLASS).is_none() {
            self.register(IOService::new(IO_RESOURCES_CLASS, IO_RESOURCES_CLASS));
        }
        let mut stack = IOService::new(IO_NETWORK_STACK_CLASS, IO_NETWORK_STACK_CLASS);
        stack.set_property("IOUserClientClass", IO_NETWORK_STACK_USER_CLIENT);
        stack.set_property("IOProviderClass", IO_RESOURCES_CLASS);
        self.register_child(IO_RESOURCES_CLASS, stack)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn registry_with_devices() -> IORegistry {
        let mut reg = IORegistry::new();
        let mut root = IOService::new("Root", "IORegistryEntry");
        root.set_property("model", "iPhone15,3");
        reg.register(root);
        let mut pe = IOService::new("AppleARMPE", "IOPlatformExpertDevice");
        pe.set_property("platform-name", "t8112");
        reg.register_child("Root", pe);
        for i in 0..3 {
            let mut dev = IOService::new(&format!("display-{i}"), "IODisplay");
            dev.set_property("width", "1179");
            reg.register_child("AppleARMPE", dev);
        }
        reg
    }

    #[test]
    fn find_by_name_and_class() {
        let reg = registry_with_devices();
        assert_eq!(reg.service_count(), 5);
        let pe = reg.find_service("AppleARMPE").unwrap();
        assert_eq!(pe.class_name, "IOPlatformExpertDevice");
        assert_eq!(pe.property("platform-name"), Some("t8112"));
        assert_eq!(pe.parent.as_deref(), Some("Root"));
        assert!(reg.find_service("Missing").is_none());
        let displays = reg.find_by_class("IODisplay");
        assert_eq!(displays.len(), 3);
        assert_eq!(displays[0].name, "display-0");
        assert!(reg.find_by_class("IONetwork").is_empty());
    }

    #[test]
    fn children_attach_to_parents() {
        let reg = registry_with_devices();
        let children = reg.children_of("AppleARMPE");
        assert_eq!(children.len(), 3);
        assert_eq!(children[2].name, "display-2");
        let root_children = reg.children_of("Root");
        assert_eq!(root_children.len(), 1);
        assert_eq!(root_children[0].name, "AppleARMPE");
        assert!(reg.children_of("Missing").is_empty());
    }

    #[test]
    fn child_of_unknown_parent_is_rejected() {
        let mut reg = IORegistry::new();
        let dev = IOService::new("orphan", "IODisplay");
        assert!(!reg.register_child("Missing", dev));
        assert_eq!(reg.service_count(), 0);
    }

    #[test]
    fn remove_detaches_from_parent() {
        let mut reg = registry_with_devices();
        let removed = reg.remove("display-1").unwrap();
        assert_eq!(removed.name, "display-1");
        assert_eq!(reg.service_count(), 4);
        let pe = reg.find_service("AppleARMPE").unwrap();
        assert_eq!(pe.children, vec!["display-0", "display-2"]);
        assert!(reg.remove("display-1").is_none());
        // Re-registering a removed name appends it at the end.
        reg.register(IOService::new("display-1", "IODisplay"));
        assert_eq!(reg.service_count(), 5);
        assert_eq!(reg.service_names()[4], "display-1");
    }

    #[test]
    fn probe_network_stack_publishes_once_under_ioresources() {
        // Probe gate (verify/network-stack): IONetworkStack is
        // in the registry with provider IOResources and user
        // client IONetworkStackUserClient, and a second publish
        // is skipped.
        let mut reg = IORegistry::new();
        assert!(reg.network_stack().is_none());
        assert!(reg.publish_network_stack());
        let stack = reg.network_stack().unwrap();
        assert_eq!(stack.class_name, "IONetworkStack");
        assert_eq!(stack.parent.as_deref(), Some("IOResources"));
        assert_eq!(
            stack.property("IOUserClientClass"),
            Some("IONetworkStackUserClient")
        );
        assert_eq!(stack.property("IOProviderClass"), Some("IOResources"));
        assert_eq!(reg.children_of("IOResources").len(), 1);
        let count = reg.service_count();
        assert!(!reg.publish_network_stack());
        assert_eq!(reg.service_count(), count);
        assert_eq!(reg.find_by_class("IONetworkStack").len(), 1);
    }

    #[test]
    fn probe_iosurface_stride_alignment_is_64() {
        // Probe gate (verify/mach-notify): IOSurface
        // answers 64-byte masks for plane offset and
        // bytes-per-row, so aligned strides and offsets
        // are multiples of 64.
        assert_eq!(iosurface_property_alignment(), (63, 63));
        for width in [1usize, 3, 17, 100, 333, 1920] {
            for bpe in [1usize, 2, 4, 8] {
                assert_eq!(iosurface_bytes_per_row(width, bpe) % 64, 0);
                assert!(iosurface_bytes_per_row(width, bpe) >= width * bpe);
            }
        }
        assert_eq!(iosurface_plane_offset(1), 64);
        assert_eq!(iosurface_plane_offset(4096), 4096);
        assert_eq!(iosurface_align_property(65, 63), 128);
    }

    #[test]
    fn probe_iosurface_lossless_family_refused_typed() {
        // Probe gate (verify/iosurface-lossless): every
        // lossless family member the oracle names is
        // refused at allocation with the typed lossless
        // error, surfacing kIOReturnUnsupported.
        for format in IOSURFACE_LOSSLESS_FORMATS {
            assert_eq!(
                classify_iosurface_format(format),
                IOSurfaceFormatClass::Lossless
            );
            let err = iosurface_allocate(64, 64, format, 4).unwrap_err();
            assert_eq!(
                err,
                IOSurfaceAllocError::LosslessUnsupported {
                    pixel_format: format
                }
            );
            assert!(err.is_lossless_refusal());
            assert_eq!(err.io_return(), IO_RETURN_UNSUPPORTED);
        }
        // The family rule covers `&`-led codes beyond the
        // named three; this synthetic code exercises the
        // rule and claims no real format.
        let unlisted = iosurface_fourcc(*b"&zz9");
        assert_eq!(
            classify_iosurface_format(unlisted),
            IOSurfaceFormatClass::Lossless
        );
        assert_eq!(
            iosurface_allocate(64, 64, unlisted, 4).unwrap_err(),
            IOSurfaceAllocError::LosslessUnsupported {
                pixel_format: unlisted
            }
        );
        // The format refusal lands before geometry is
        // considered, at the point where the caller can
        // still choose a linear format.
        assert_eq!(
            iosurface_allocate(0, 0, IOSURFACE_FORMAT_LOSSLESS_RHA, 8).unwrap_err(),
            IOSurfaceAllocError::LosslessUnsupported {
                pixel_format: IOSURFACE_FORMAT_LOSSLESS_RHA
            }
        );
    }

    #[test]
    fn probe_iosurface_unknown_format_refused_distinct() {
        // Probe gate (verify/iosurface-lossless): a format
        // outside the linear set is refused typed, with a
        // refusal distinct from the lossless one, rather
        // than allocated blank.
        for format in [iosurface_fourcc(*b"ZZZZ"), 0] {
            assert_eq!(
                classify_iosurface_format(format),
                IOSurfaceFormatClass::Unknown
            );
            let err = iosurface_allocate(64, 64, format, 4).unwrap_err();
            assert_eq!(
                err,
                IOSurfaceAllocError::UnknownFormat {
                    pixel_format: format
                }
            );
            assert!(!err.is_lossless_refusal());
            assert_eq!(err.io_return(), IO_RETURN_UNSUPPORTED);
        }
    }

    #[test]
    fn probe_iosurface_linear_geometry_aligned() {
        // Probe gate (verify/iosurface-lossless): linear
        // allocations carry 64-byte aligned bytes-per-row
        // and plane offsets, and a total size consistent
        // with the planes.
        let surface = iosurface_allocate(100, 50, IOSURFACE_FORMAT_BGRA, 4).unwrap();
        assert_eq!(surface.plane_count(), 1);
        assert_eq!(surface.bytes_per_row(), 448);
        assert_eq!(surface.plane(0).unwrap().offset, 0);
        assert_eq!(surface.plane(0).unwrap().size, 448 * 50);
        assert_eq!(surface.total_size, 448 * 50);

        let surface = iosurface_allocate(17, 3, IOSURFACE_FORMAT_RGBA, 4).unwrap();
        assert_eq!(surface.bytes_per_row(), 128);
        assert_eq!(surface.total_size, 128 * 3);

        let surface = iosurface_allocate(1920, 1080, IOSURFACE_FORMAT_BGRA, 4).unwrap();
        assert_eq!(surface.bytes_per_row(), 7680);
        assert_eq!(surface.total_size, 7680 * 1080);

        for (width, height) in [(1usize, 1usize), (3, 7), (333, 111), (1024, 768)] {
            for format in [IOSURFACE_FORMAT_BGRA, IOSURFACE_FORMAT_RGBA] {
                let surface = iosurface_allocate(width, height, format, 4).unwrap();
                assert_eq!(surface.width, width);
                assert_eq!(surface.height, height);
                assert_eq!(surface.pixel_format, format);
                let mut expected_total = 0usize;
                for plane in &surface.planes {
                    assert_eq!(plane.bytes_per_row % 64, 0);
                    assert_eq!(plane.offset % 64, 0);
                    assert_eq!(
                        plane.bytes_per_row,
                        iosurface_bytes_per_row(plane.width, plane.bytes_per_element)
                    );
                    assert!(plane.bytes_per_row >= plane.width * plane.bytes_per_element);
                    assert_eq!(plane.size, plane.bytes_per_row * plane.height);
                    assert_eq!(plane.offset, iosurface_plane_offset(expected_total));
                    expected_total = plane.offset + plane.size;
                }
                assert_eq!(surface.total_size, expected_total);
            }
        }
    }

    #[test]
    fn probe_iosurface_biplanar_geometry() {
        // Probe gate (verify/iosurface-lossless): 420v and
        // x420 allocate two planes, full-resolution luma
        // and half-resolution chroma rounded up, each
        // 64-byte aligned.
        let surface = iosurface_allocate(640, 480, IOSURFACE_FORMAT_420V, 1).unwrap();
        assert_eq!(surface.plane_count(), 2);
        let luma = surface.plane(0).unwrap();
        assert_eq!(
            (luma.width, luma.height, luma.bytes_per_element),
            (640, 480, 1)
        );
        assert_eq!(luma.bytes_per_row, 640);
        assert_eq!(luma.size, 640 * 480);
        let chroma = surface.plane(1).unwrap();
        assert_eq!(
            (chroma.width, chroma.height, chroma.bytes_per_element),
            (320, 240, 2)
        );
        assert_eq!(chroma.offset, luma.size);
        assert_eq!(chroma.offset % 64, 0);
        assert_eq!(surface.total_size, chroma.offset + chroma.size);

        let surface = iosurface_allocate(641, 481, IOSURFACE_FORMAT_420V, 1).unwrap();
        let chroma = surface.plane(1).unwrap();
        assert_eq!((chroma.width, chroma.height), (321, 241));
        assert_eq!(chroma.bytes_per_row % 64, 0);
        assert_eq!(surface.total_size, chroma.offset + chroma.size);

        let surface = iosurface_allocate(640, 480, IOSURFACE_FORMAT_X420, 2).unwrap();
        let luma = surface.plane(0).unwrap();
        assert_eq!(luma.bytes_per_element, 2);
        assert_eq!(luma.bytes_per_row, 1280);
        let chroma = surface.plane(1).unwrap();
        assert_eq!(chroma.bytes_per_element, 4);
        assert_eq!(chroma.bytes_per_row, 1280);
        assert_eq!(surface.total_size, 1280 * 480 + 1280 * 240);
    }

    #[test]
    fn probe_iosurface_invalid_geometry_refused() {
        // Probe gate (verify/iosurface-lossless): zero
        // dimensions, a bytes-per-element that does not
        // match the format, and overflowing geometry are
        // refused typed.
        for (width, height) in [(0usize, 64usize), (64, 0), (0, 0)] {
            let err = iosurface_allocate(width, height, IOSURFACE_FORMAT_BGRA, 4).unwrap_err();
            assert_eq!(err, IOSurfaceAllocError::InvalidGeometry { width, height });
            assert_eq!(err.io_return(), IO_RETURN_BAD_ARGUMENT);
        }
        assert_eq!(
            iosurface_allocate(64, 64, IOSURFACE_FORMAT_BGRA, 3).unwrap_err(),
            IOSurfaceAllocError::BytesPerElementMismatch {
                pixel_format: IOSURFACE_FORMAT_BGRA,
                expected: 4,
                got: 3
            }
        );
        assert_eq!(
            iosurface_allocate(64, 64, IOSURFACE_FORMAT_BGRA, 0).unwrap_err(),
            IOSurfaceAllocError::BytesPerElementMismatch {
                pixel_format: IOSURFACE_FORMAT_BGRA,
                expected: 4,
                got: 0
            }
        );
        assert_eq!(
            iosurface_allocate(64, 64, IOSURFACE_FORMAT_420V, 4).unwrap_err(),
            IOSurfaceAllocError::BytesPerElementMismatch {
                pixel_format: IOSURFACE_FORMAT_420V,
                expected: 1,
                got: 4
            }
        );
        // Row width overflows.
        assert!(matches!(
            iosurface_allocate(usize::MAX / 2, 4, IOSURFACE_FORMAT_BGRA, 4),
            Err(IOSurfaceAllocError::Overflow { .. })
        ));
        // Row fits, plane size overflows.
        assert!(matches!(
            iosurface_allocate(1 << 32, 1 << 32, IOSURFACE_FORMAT_BGRA, 4),
            Err(IOSurfaceAllocError::Overflow { .. })
        ));
        // Alignment of the row overflows.
        assert!(matches!(
            iosurface_allocate(usize::MAX, 1, IOSURFACE_FORMAT_420V, 1),
            Err(IOSurfaceAllocError::Overflow { .. })
        ));
        assert_eq!(
            iosurface_allocate(usize::MAX / 2, 4, IOSURFACE_FORMAT_BGRA, 4)
                .unwrap_err()
                .io_return(),
            IO_RETURN_NO_MEMORY
        );
    }

    #[test]
    fn probe_iosurface_lossless_retry_linear_allocates() {
        // Probe gate (verify/iosurface-lossless): the
        // retry shape the refusal exists for. A lossless
        // request is refused, and the same geometry in a
        // linear format allocates.
        // SBRendererService's shape: `&RhA` refused, the
        // linear RGBA retry allocates.
        let err = iosurface_allocate(256, 256, IOSURFACE_FORMAT_LOSSLESS_RHA, 8).unwrap_err();
        assert!(err.is_lossless_refusal());
        let surface = iosurface_allocate(256, 256, IOSURFACE_FORMAT_RGBA, 4).unwrap();
        assert_eq!(surface.bytes_per_row() % 64, 0);
        assert_eq!(surface.total_size, surface.bytes_per_row() * 256);
        // WebKit's shape: `&w3r` refused, the linear retry
        // allocates at the same geometry.
        assert!(
            iosurface_allocate(1280, 720, IOSURFACE_FORMAT_LOSSLESS_W3R, 4)
                .unwrap_err()
                .is_lossless_refusal()
        );
        let surface = iosurface_allocate(1280, 720, IOSURFACE_FORMAT_420V, 1).unwrap();
        assert_eq!(surface.plane_count(), 2);
        assert_eq!((surface.width, surface.height), (1280, 720));
    }

    #[test]
    fn probe_iosurface_rgba16f_geometry_aligned() {
        // Probe gate (verify/iosurface-rgba16f): RGhA
        // allocates as a single-plane linear format at
        // eight bytes per pixel, with the same 64-byte
        // aligned geometry as the 8-bit formats.
        assert_eq!(
            classify_iosurface_format(IOSURFACE_FORMAT_RGHA),
            IOSurfaceFormatClass::Linear
        );
        let surface = iosurface_allocate(100, 50, IOSURFACE_FORMAT_RGHA, 8).unwrap();
        assert_eq!(surface.plane_count(), 1);
        let plane = surface.plane(0).unwrap();
        assert_eq!(plane.bytes_per_element, 8);
        // 100 * 8 = 800, aligned up to a multiple of 64.
        assert_eq!(surface.bytes_per_row(), 832);
        assert_eq!(plane.offset, 0);
        assert_eq!(surface.total_size, 832 * 50);

        let surface = iosurface_allocate(1920, 1080, IOSURFACE_FORMAT_RGHA, 8).unwrap();
        assert_eq!(surface.bytes_per_row(), 15360);
        assert_eq!(surface.total_size, 15360 * 1080);

        for (width, height) in [(1usize, 1usize), (3, 7), (333, 111), (1024, 768)] {
            let surface = iosurface_allocate(width, height, IOSURFACE_FORMAT_RGHA, 8).unwrap();
            assert_eq!(surface.pixel_format, IOSURFACE_FORMAT_RGHA);
            let plane = surface.plane(0).unwrap();
            assert_eq!(plane.bytes_per_row % 64, 0);
            assert_eq!(plane.offset % 64, 0);
            assert_eq!(
                plane.bytes_per_row,
                iosurface_bytes_per_row(width, IOSURFACE_RGHA_BYTES_PER_PIXEL)
            );
            assert!(plane.bytes_per_row >= width * IOSURFACE_RGHA_BYTES_PER_PIXEL);
            assert_eq!(surface.total_size, plane.bytes_per_row * height);
        }

        // The 8-bit bytes-per-element does not satisfy the
        // half-float format.
        assert_eq!(
            iosurface_allocate(64, 64, IOSURFACE_FORMAT_RGHA, 4).unwrap_err(),
            IOSurfaceAllocError::BytesPerElementMismatch {
                pixel_format: IOSURFACE_FORMAT_RGHA,
                expected: 8,
                got: 4
            }
        );
        // RGhA allocating does not open the lossless family:
        // `&RhA` is still refused typed, before geometry.
        assert_eq!(
            classify_iosurface_format(IOSURFACE_FORMAT_LOSSLESS_RHA),
            IOSurfaceFormatClass::Lossless
        );
        assert!(
            iosurface_allocate(64, 64, IOSURFACE_FORMAT_LOSSLESS_RHA, 8)
                .unwrap_err()
                .is_lossless_refusal()
        );
    }

    #[test]
    fn probe_iosurface_front_buffer_validation() {
        // Probe gate (verify/iosurface-rgba16f): a front
        // buffer validates when it is non-planar, 1x1
        // element, its rows cover the visible width, and
        // its final visible row fits the allocation; each
        // violation is refused typed.
        // 100x50 RGhA: rows of 832, visible row 800 bytes.
        let front = iosurface_validate_front_buffer(100, 50, 1, 1, 1, 8, 832, 832 * 50).unwrap();
        assert_eq!(front.visible_row_bytes, 800);
        assert_eq!(front.visible_bytes, 49 * 832 + 800);
        // The final row needs no padding after it: an
        // allocation ending exactly at the final visible
        // byte still validates.
        let exact = 49 * 832 + 800;
        assert_eq!(
            iosurface_validate_front_buffer(100, 50, 1, 1, 1, 8, 832, exact)
                .unwrap()
                .visible_bytes,
            exact
        );
        // One byte short of the final visible row refuses.
        assert_eq!(
            iosurface_validate_front_buffer(100, 50, 1, 1, 1, 8, 832, exact - 1).unwrap_err(),
            IOSurfaceFrontBufferError::Truncated {
                needed: exact,
                alloc_size: exact - 1
            }
        );
        // A row narrower than the visible row refuses even
        // with a large allocation behind it.
        assert_eq!(
            iosurface_validate_front_buffer(100, 50, 1, 1, 1, 8, 799, usize::MAX / 2)
                .unwrap_err(),
            IOSurfaceFrontBufferError::RowTooNarrow {
                bytes_per_row: 799,
                required: 800
            }
        );
        // Planar and blocked-element surfaces refuse.
        assert_eq!(
            iosurface_validate_front_buffer(100, 50, 2, 1, 1, 8, 832, 832 * 50).unwrap_err(),
            IOSurfaceFrontBufferError::Planar { plane_count: 2 }
        );
        assert_eq!(
            iosurface_validate_front_buffer(100, 50, 0, 1, 1, 8, 832, 832 * 50).unwrap_err(),
            IOSurfaceFrontBufferError::Planar { plane_count: 0 }
        );
        assert_eq!(
            iosurface_validate_front_buffer(100, 50, 1, 2, 1, 8, 832, 832 * 50).unwrap_err(),
            IOSurfaceFrontBufferError::ElementNot1x1 {
                element_width: 2,
                element_height: 1
            }
        );
        assert_eq!(
            iosurface_validate_front_buffer(100, 50, 1, 1, 2, 8, 832, 832 * 50).unwrap_err(),
            IOSurfaceFrontBufferError::ElementNot1x1 {
                element_width: 1,
                element_height: 2
            }
        );
        for (width, height) in [(0usize, 50usize), (100, 0)] {
            assert_eq!(
                iosurface_validate_front_buffer(width, height, 1, 1, 1, 8, 832, 832 * 50)
                    .unwrap_err(),
                IOSurfaceFrontBufferError::InvalidGeometry { width, height }
            );
        }
        // Refusals surface as kIOReturnBadArgument.
        assert_eq!(
            iosurface_validate_front_buffer(100, 50, 2, 1, 1, 8, 832, 0)
                .unwrap_err()
                .io_return(),
            IO_RETURN_BAD_ARGUMENT
        );

        // An allocation validates against its own total
        // size, and a biplanar allocation refuses as a
        // front buffer.
        let surface = iosurface_allocate(64, 32, IOSURFACE_FORMAT_RGHA, 8).unwrap();
        let front =
            iosurface_validate_allocation_front_buffer(&surface, surface.total_size).unwrap();
        assert_eq!(front.bytes_per_row, surface.bytes_per_row());
        assert!(matches!(
            iosurface_validate_allocation_front_buffer(&surface, surface.total_size - 64),
            Err(IOSurfaceFrontBufferError::Truncated { .. })
        ));
        let biplanar = iosurface_allocate(64, 32, IOSURFACE_FORMAT_420V, 1).unwrap();
        assert_eq!(
            iosurface_validate_allocation_front_buffer(&biplanar, biplanar.total_size)
                .unwrap_err(),
            IOSurfaceFrontBufferError::Planar { plane_count: 2 }
        );
    }

    #[test]
    fn probe_iosurface_front_buffer_overflow_refused() {
        // Probe gate (verify/iosurface-rgba16f): geometry
        // whose byte size overflows usize is refused typed
        // instead of wrapping into a small in-bounds
        // extent.
        // Visible row width overflows.
        assert!(matches!(
            iosurface_validate_front_buffer(usize::MAX / 4, 2, 1, 1, 1, 8, usize::MAX, usize::MAX),
            Err(IOSurfaceFrontBufferError::Overflow { .. })
        ));
        // Row fits; the final-row extent overflows.
        assert!(matches!(
            iosurface_validate_front_buffer(1 << 32, 1 << 32, 1, 1, 1, 8, 1 << 36, usize::MAX),
            Err(IOSurfaceFrontBufferError::Overflow { .. })
        ));
        assert_eq!(
            iosurface_validate_front_buffer(usize::MAX / 4, 2, 1, 1, 1, 8, usize::MAX, usize::MAX)
                .unwrap_err()
                .io_return(),
            IO_RETURN_NO_MEMORY
        );
    }

    #[test]
    fn probe_iosurface_half_conversion_values() {
        // Probe gate (verify/iosurface-rgba16f): known
        // half values convert to the expected opaque
        // RGBA8 bytes, with clamping at both ends.
        // 0.0, 0.25, 0.5, 1.0 decode exactly.
        assert_eq!(iosurface_half_to_f32(0x0000), 0.0);
        assert_eq!(iosurface_half_to_f32(0x3400), 0.25);
        assert_eq!(iosurface_half_to_f32(0x3800), 0.5);
        assert_eq!(iosurface_half_to_f32(0x3c00), 1.0);
        assert_eq!(iosurface_half_to_f32(0x4000), 2.0);
        assert_eq!(iosurface_half_to_f32(0xbc00), -1.0);
        assert_eq!(iosurface_half_to_f32(0x7c00), f32::INFINITY);
        assert!(iosurface_half_to_f32(0x7e00).is_nan());
        // Smallest subnormal: 2^-24.
        assert_eq!(iosurface_half_to_f32(0x0001), 1.0 / 16_777_216.0);

        assert_eq!(iosurface_half_to_unorm8(0x0000), 0);
        assert_eq!(iosurface_half_to_unorm8(0x3400), 64);
        assert_eq!(iosurface_half_to_unorm8(0x3800), 128);
        assert_eq!(iosurface_half_to_unorm8(0x3c00), 255);
        // Above 1.0 saturates; below 0.0 floors; NaN is 0.
        assert_eq!(iosurface_half_to_unorm8(0x4000), 255);
        assert_eq!(iosurface_half_to_unorm8(0x7c00), 255);
        assert_eq!(iosurface_half_to_unorm8(0xbc00), 0);
        assert_eq!(iosurface_half_to_unorm8(0xfc00), 0);
        assert_eq!(iosurface_half_to_unorm8(0x7e00), 0);
        assert_eq!(iosurface_half_to_unorm8(0x8000), 0);
        assert_eq!(iosurface_half_to_unorm8(0x0001), 0);

        // A full pixel: alpha is forced opaque whatever
        // the stored alpha half says.
        let mut pixel = [0u8; 8];
        pixel[0..2].copy_from_slice(&0x3c00u16.to_le_bytes()); // R 1.0
        pixel[2..4].copy_from_slice(&0x3800u16.to_le_bytes()); // G 0.5
        pixel[4..6].copy_from_slice(&0x0000u16.to_le_bytes()); // B 0.0
        pixel[6..8].copy_from_slice(&0x0000u16.to_le_bytes()); // A 0.0
        assert_eq!(iosurface_rgba16f_pixel_to_rgba8(&pixel), [255, 128, 0, 255]);
    }

    #[test]
    fn probe_iosurface_rgba16f_convert_rows() {
        // Probe gate (verify/iosurface-rgba16f): row
        // conversion honours the source stride, reads
        // unaligned sources safely, and refuses a
        // truncated buffer without touching the output.
        // 2x2 RGhA at a padded stride of 32 bytes per row.
        let mut src = vec![0xeeu8; 32 * 2];
        let put = |src: &mut [u8], x: usize, y: usize, rgba: [u16; 4]| {
            let at = y * 32 + x * 8;
            for (i, channel) in rgba.iter().enumerate() {
                src[at + i * 2..at + i * 2 + 2].copy_from_slice(&channel.to_le_bytes());
            }
        };
        put(&mut src, 0, 0, [0x3c00, 0x0000, 0x0000, 0x3c00]);
        put(&mut src, 1, 0, [0x0000, 0x3800, 0x0000, 0x3c00]);
        put(&mut src, 0, 1, [0x0000, 0x0000, 0x3400, 0x3c00]);
        put(&mut src, 1, 1, [0x4000, 0xbc00, 0x7e00, 0x0000]);
        let mut dst = vec![0u8; 2 * 2 * 4];
        iosurface_convert_rgba16f_to_rgba8(&src, 2, 2, 32, &mut dst).unwrap();
        assert_eq!(
            dst,
            vec![
                255, 0, 0, 255, // (1.0, 0, 0)
                0, 128, 0, 255, // (0, 0.5, 0)
                0, 0, 64, 255, // (0, 0, 0.25)
                255, 0, 0, 255, // (2.0 clamp, -1.0 clamp, NaN)
            ]
        );

        // The same pixels at an odd byte offset convert
        // identically: reads copy bytes out, so no
        // half-aligned load is involved.
        let mut shifted = vec![0xaau8];
        shifted.extend_from_slice(&src);
        let mut dst2 = vec![0u8; 2 * 2 * 4];
        iosurface_convert_rgba16f_to_rgba8(&shifted[1..], 2, 2, 32, &mut dst2).unwrap();
        assert_eq!(dst2, dst);

        // A buffer cut inside the final visible row is
        // refused, and the output keeps its old bytes.
        let mut dst3 = vec![0x5au8; 2 * 2 * 4];
        let needed = 32 + 16;
        assert_eq!(
            iosurface_convert_rgba16f_to_rgba8(&src[..needed - 1], 2, 2, 32, &mut dst3)
                .unwrap_err(),
            IOSurfaceFrontBufferError::Truncated {
                needed,
                alloc_size: needed - 1
            }
        );
        assert!(dst3.iter().all(|&b| b == 0x5a));
        // A narrow row stride refuses too.
        assert!(matches!(
            iosurface_convert_rgba16f_to_rgba8(&src, 2, 2, 15, &mut dst3),
            Err(IOSurfaceFrontBufferError::RowTooNarrow { .. })
        ));
    }

    fn import_order_surface() -> IOSurface {
        // The oracle's case is a shared FP16 surface, so
        // the import-order probes run over an RGhA
        // allocation.
        IOSurface::new(iosurface_allocate(64, 64, IOSURFACE_FORMAT_RGHA, 8).unwrap())
    }

    fn wait_for_import_in_flight(surface: &IOSurface) {
        // Poll until a spawned import has taken its
        // snapshot, so registrations after this returns
        // are late writers for that import. The deadline
        // keeps a broken import from hanging the suite.
        use std::time::{Duration, Instant};
        let deadline = Instant::now() + Duration::from_secs(5);
        while surface.writer_registry().imports_in_flight() == 0 {
            assert!(Instant::now() < deadline, "import never took its snapshot");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn probe_iosurface_import_no_writers_returns_immediately() {
        // Probe gate (verify/iosurface-import-order): a
        // shader-read-only import with no recorded
        // external writer continues at once and still
        // creates its view.
        use std::time::{Duration, Instant};
        assert_eq!(IOSURFACE_IMPORT_WAIT_TIMEOUT, Duration::from_millis(500));
        let surface = import_order_surface();
        let started = Instant::now();
        let import = surface.import_shader_read_only(IOSurfaceContextId(2));
        assert!(started.elapsed() < Duration::from_millis(100));
        assert_eq!(import.outcome, IOSurfaceImportOutcome::NoExternalWriters);
        assert!(!import.outcome.waited_for_writers());
        assert!(!import.outcome.timed_out());
        assert_eq!(import.view.context, IOSurfaceContextId(2));
        assert_eq!(import.view.usage, IOSurfaceImportUsage::ShaderReadOnly);
        assert_eq!(
            (
                import.view.width,
                import.view.height,
                import.view.pixel_format
            ),
            (64, 64, IOSURFACE_FORMAT_RGHA)
        );
        let stats = surface.writer_registry().stats();
        assert_eq!(stats.imports, 1);
        assert_eq!(stats.imports_waited, 0);
        assert_eq!(stats.import_timeouts, 0);
        assert_eq!(surface.writer_registry().imports_in_flight(), 0);

        // A writer that already completed records no
        // wait either: completion removes it from the
        // pending set a snapshot can capture.
        let writer = surface.register_writer(IOSurfaceContextId(1));
        assert!(surface.complete_writer(writer));
        let started = Instant::now();
        let import = surface.import_shader_read_only(IOSurfaceContextId(2));
        assert!(started.elapsed() < Duration::from_millis(100));
        assert_eq!(import.outcome, IOSurfaceImportOutcome::NoExternalWriters);
        assert!(import.view.import_sequence > 0);
    }

    #[test]
    fn probe_iosurface_import_waits_for_pending_writer() {
        // Probe gate (verify/iosurface-import-order): a
        // shader-read-only import with a pending external
        // writer waits, and proceeds once the writer
        // completes. The elapsed lower bound is the
        // ordering evidence: the import cannot have
        // returned before the completion it waited for.
        use std::sync::Arc;
        use std::time::{Duration, Instant};
        let surface = Arc::new(import_order_surface());
        let writer = surface.register_writer(IOSurfaceContextId(1));
        let completer = {
            let surface = Arc::clone(&surface);
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(60));
                assert!(surface.complete_writer(writer));
            })
        };
        let started = Instant::now();
        let import = surface.import_with_timeout(
            IOSurfaceContextId(2),
            IOSurfaceImportUsage::ShaderReadOnly,
            Duration::from_secs(5),
        );
        let elapsed = started.elapsed();
        completer.join().unwrap();
        assert!(elapsed >= Duration::from_millis(50), "elapsed {elapsed:?}");
        assert!(elapsed < Duration::from_secs(2), "elapsed {elapsed:?}");
        match import.outcome {
            IOSurfaceImportOutcome::Waited { writers, waited } => {
                assert_eq!(writers, 1);
                assert!(waited >= Duration::from_millis(50), "waited {waited:?}");
            }
            other => panic!("expected Waited, got {other:?}"),
        }
        assert_eq!(import.view.pixel_format, IOSURFACE_FORMAT_RGHA);
        let stats = surface.writer_registry().stats();
        assert_eq!(stats.imports_waited, 1);
        assert_eq!(stats.import_timeouts, 0);
        assert_eq!(stats.writers_completed, 1);
    }

    #[test]
    fn probe_iosurface_import_waits_for_all_snapshot_writers() {
        // Probe gate (verify/iosurface-import-order):
        // the snapshot covers every pending external
        // writer, and the import proceeds only after the
        // last of them completes.
        use std::sync::Arc;
        use std::time::{Duration, Instant};
        let surface = Arc::new(import_order_surface());
        let first = surface.register_writer(IOSurfaceContextId(1));
        let second = surface.register_writer(IOSurfaceContextId(3));
        assert!(second.sequence > first.sequence);
        let completer = {
            let surface = Arc::clone(&surface);
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(30));
                assert!(surface.complete_writer(first));
                std::thread::sleep(Duration::from_millis(50));
                assert!(surface.complete_writer(second));
            })
        };
        let started = Instant::now();
        let import = surface.import_with_timeout(
            IOSurfaceContextId(2),
            IOSurfaceImportUsage::ShaderReadOnly,
            Duration::from_secs(5),
        );
        let elapsed = started.elapsed();
        completer.join().unwrap();
        // The first writer alone completing at ~30 ms
        // must not release the import.
        assert!(elapsed >= Duration::from_millis(70), "elapsed {elapsed:?}");
        match import.outcome {
            IOSurfaceImportOutcome::Waited { writers, .. } => assert_eq!(writers, 2),
            other => panic!("expected Waited, got {other:?}"),
        }
    }

    #[test]
    fn probe_iosurface_import_own_context_writer_does_not_block() {
        // Probe gate (verify/iosurface-import-order):
        // the snapshot covers writers of other contexts
        // only. The importer's own pending submission is
        // ordered by its own queue and records no wait.
        use std::time::{Duration, Instant};
        let surface = import_order_surface();
        let own = surface.register_writer(IOSurfaceContextId(2));
        let started = Instant::now();
        let import = surface.import_shader_read_only(IOSurfaceContextId(2));
        assert!(started.elapsed() < Duration::from_millis(100));
        assert_eq!(import.outcome, IOSurfaceImportOutcome::NoExternalWriters);
        // The own writer is still pending for a different
        // importer, which does order against it.
        assert_eq!(surface.writer_registry().pending_writers(), vec![own]);
        assert!(surface.complete_writer(own));
    }

    #[test]
    fn probe_iosurface_import_timeout_bounded() {
        // Probe gate (verify/iosurface-import-order):
        // the wait is bounded. A writer that never
        // completes returns the recorded timeout outcome
        // at the bound instead of hanging, the view is
        // still created, and the registry counts the
        // timeout.
        use std::time::{Duration, Instant};
        let surface = import_order_surface();
        let writer = surface.register_writer(IOSurfaceContextId(1));
        let started = Instant::now();
        let import = surface.import_with_timeout(
            IOSurfaceContextId(2),
            IOSurfaceImportUsage::ShaderReadOnly,
            Duration::from_millis(60),
        );
        let elapsed = started.elapsed();
        assert!(elapsed >= Duration::from_millis(60), "elapsed {elapsed:?}");
        assert!(elapsed < Duration::from_secs(2), "elapsed {elapsed:?}");
        assert!(import.outcome.timed_out());
        match import.outcome {
            IOSurfaceImportOutcome::TimedOut {
                writers,
                pending,
                waited,
            } => {
                assert_eq!(writers, 1);
                assert_eq!(pending, vec![writer]);
                assert!(waited >= Duration::from_millis(60), "waited {waited:?}");
            }
            other => panic!("expected TimedOut, got {other:?}"),
        }
        assert_eq!(import.view.context, IOSurfaceContextId(2));
        let stats = surface.writer_registry().stats();
        assert_eq!(stats.import_timeouts, 1);
        assert_eq!(stats.imports_waited, 0);
        assert_eq!(surface.writer_registry().imports_in_flight(), 0);
        // The writer is untouched by the timeout: it is
        // still pending, and completing it clears the
        // next import.
        assert_eq!(surface.writer_registry().pending_writers(), vec![writer]);
        assert!(surface.complete_writer(writer));
        let import = surface.import_shader_read_only(IOSurfaceContextId(2));
        assert_eq!(import.outcome, IOSurfaceImportOutcome::NoExternalWriters);
    }

    #[test]
    fn probe_iosurface_import_late_writer_does_not_block() {
        // Probe gate (verify/iosurface-import-order): a
        // writer registered after the snapshot is out of
        // scope. The import waits only for its snapshot
        // and returns while the late writer is still
        // pending.
        use std::sync::Arc;
        use std::time::{Duration, Instant};
        let surface = Arc::new(import_order_surface());
        let snapshot_writer = surface.register_writer(IOSurfaceContextId(1));
        let importer = {
            let surface = Arc::clone(&surface);
            std::thread::spawn(move || {
                surface.import_with_timeout(
                    IOSurfaceContextId(2),
                    IOSurfaceImportUsage::ShaderReadOnly,
                    Duration::from_secs(5),
                )
            })
        };
        wait_for_import_in_flight(&surface);
        // Registered after the snapshot: not waited on.
        let late_writer = surface.register_writer(IOSurfaceContextId(3));
        let completed_at = Instant::now();
        assert!(surface.complete_writer(snapshot_writer));
        let import = importer.join().unwrap();
        assert!(
            completed_at.elapsed() < Duration::from_secs(1),
            "import held by late writer for {:?}",
            completed_at.elapsed()
        );
        match import.outcome {
            IOSurfaceImportOutcome::Waited { writers, .. } => assert_eq!(writers, 1),
            other => panic!("expected Waited, got {other:?}"),
        }
        assert_eq!(
            surface.writer_registry().pending_writers(),
            vec![late_writer]
        );
        assert!(surface.complete_writer(late_writer));
    }

    #[test]
    fn probe_iosurface_import_lock_free_during_wait() {
        // Probe gate (verify/iosurface-import-order):
        // the registry lock is not held during the wait.
        // While an import is blocked on its snapshot,
        // registering a writer and reading the registry
        // complete promptly on another thread; had the
        // wait held the lock, both would block until the
        // import's bound expired.
        use std::sync::Arc;
        use std::time::{Duration, Instant};
        let surface = Arc::new(import_order_surface());
        let writer = surface.register_writer(IOSurfaceContextId(1));
        let importer = {
            let surface = Arc::clone(&surface);
            std::thread::spawn(move || {
                surface.import_with_timeout(
                    IOSurfaceContextId(2),
                    IOSurfaceImportUsage::ShaderReadOnly,
                    Duration::from_secs(5),
                )
            })
        };
        wait_for_import_in_flight(&surface);
        assert!(!importer.is_finished());
        let started = Instant::now();
        let late = surface.register_writer(IOSurfaceContextId(3));
        assert_eq!(surface.writer_registry().pending_writer_count(), 2);
        assert_eq!(surface.writer_registry().stats().writers_registered, 2);
        assert!(
            started.elapsed() < Duration::from_millis(100),
            "registry access blocked for {:?}",
            started.elapsed()
        );
        assert!(!importer.is_finished());
        assert!(surface.complete_writer(writer));
        let import = importer.join().unwrap();
        match import.outcome {
            IOSurfaceImportOutcome::Waited { writers, .. } => assert_eq!(writers, 1),
            other => panic!("expected Waited, got {other:?}"),
        }
        assert!(surface.complete_writer(late));
    }

    #[test]
    fn probe_iosurface_import_read_write_skips_wait() {
        // Probe gate (verify/iosurface-import-order):
        // only shader-read-only imports order against
        // writers. A read-write import over a pending
        // external writer continues at once.
        use std::time::{Duration, Instant};
        let surface = import_order_surface();
        let writer = surface.register_writer(IOSurfaceContextId(1));
        let started = Instant::now();
        let import = surface.import(IOSurfaceContextId(2), IOSurfaceImportUsage::ReadWrite);
        assert!(started.elapsed() < Duration::from_millis(100));
        assert_eq!(import.outcome, IOSurfaceImportOutcome::NotShaderReadOnly);
        assert_eq!(import.view.usage, IOSurfaceImportUsage::ReadWrite);
        assert_eq!(surface.writer_registry().imports_in_flight(), 0);
        assert!(surface.complete_writer(writer));
    }

    #[test]
    fn probe_iosurface_writer_registry_sequences() {
        // Probe gate (verify/iosurface-import-order):
        // submission sequences increase monotonically and
        // are never reused, completion removes exactly
        // the named submission, and completing an unknown
        // or already-completed reference reports false.
        let surface = import_order_surface();
        let first = surface.register_writer(IOSurfaceContextId(1));
        let second = surface.register_writer(IOSurfaceContextId(1));
        let third = surface.register_writer(IOSurfaceContextId(2));
        assert!(first.sequence < second.sequence);
        assert!(second.sequence < third.sequence);
        assert_eq!(
            surface.writer_registry().pending_writers(),
            vec![first, second, third]
        );
        assert!(surface.complete_writer(second));
        assert!(!surface.complete_writer(second));
        assert!(!surface.complete_writer(IOSurfaceWriterRef {
            context: IOSurfaceContextId(9),
            sequence: 99,
        }));
        assert_eq!(
            surface.writer_registry().pending_writers(),
            vec![first, third]
        );
        let fourth = surface.register_writer(IOSurfaceContextId(2));
        assert!(fourth.sequence > third.sequence);
        let stats = surface.writer_registry().stats();
        assert_eq!(stats.writers_registered, 4);
        assert_eq!(stats.writers_completed, 1);
    }

    #[test]
    fn probe_iosurface_import_for_read_sees_writer_pixels() {
        // Probe gate (verify/iosurface-import-order):
        // the writer locks the surface, writes known
        // pixels, and holds the lock; the reader's
        // import blocks until the writer unlocks and
        // then sees the writer's pixels, not the
        // zero-filled surface it would have sampled
        // mid-write.
        use std::sync::Arc;
        use std::time::{Duration, Instant};
        let surface = Arc::new(import_order_surface());
        let bpr = surface.allocation().bytes_per_row();
        // Two known RGhA pixels: (1.0, 0.5, 0.25, 1.0)
        // and (0.0, 1.0, 0.5, 1.0) as little-endian
        // halves.
        let known: [u8; 16] = [
            0x00, 0x3c, 0x00, 0x38, 0x00, 0x34, 0x00, 0x3c, //
            0x00, 0x00, 0x00, 0x3c, 0x00, 0x38, 0x00, 0x3c,
        ];
        let writer_thread = {
            let surface = Arc::clone(&surface);
            std::thread::spawn(move || {
                let lock = surface.lock_for_write(IOSurfaceContextId(1));
                assert!(lock.write(0, &known));
                // Hold the lock: the submission stays
                // pending while the reader imports.
                std::thread::sleep(Duration::from_millis(80));
                assert!(lock.unlock());
            })
        };
        // Let the writer take its lock before importing,
        // so the import snapshots a pending writer.
        let deadline = Instant::now() + Duration::from_secs(5);
        while surface.writer_registry().pending_writer_count() == 0 {
            assert!(Instant::now() < deadline, "writer never locked");
            std::thread::sleep(Duration::from_millis(1));
        }
        let started = Instant::now();
        let read = surface.import_for_read_with_timeout(
            IOSurfaceContextId(2),
            Duration::from_secs(5),
        );
        let elapsed = started.elapsed();
        writer_thread.join().unwrap();
        assert!(elapsed >= Duration::from_millis(50), "elapsed {elapsed:?}");
        match read.import.outcome {
            IOSurfaceImportOutcome::Waited { writers, .. } => assert_eq!(writers, 1),
            other => panic!("expected Waited, got {other:?}"),
        }
        assert_eq!(&read.pixels[0..16], &known);
        assert!(read.pixels[bpr..bpr + 16].iter().all(|byte| *byte == 0));
        assert_eq!(read.pixels.len(), surface.allocation().total_size);
    }

    #[test]
    fn probe_iosurface_import_for_read_timeout_returns_current_pixels() {
        // Probe gate (verify/iosurface-import-order):
        // a writer that never unlocks yields the
        // recorded timeout within the bound, and the
        // read still returns the surface's current
        // contents instead of hanging behind the open
        // write lock.
        use std::time::{Duration, Instant};
        let surface = import_order_surface();
        let lock = surface.lock_for_write(IOSurfaceContextId(1));
        assert!(lock.write(0, &[0xab; 8]));
        let started = Instant::now();
        let read = surface.import_for_read_with_timeout(
            IOSurfaceContextId(2),
            Duration::from_millis(60),
        );
        let elapsed = started.elapsed();
        assert!(elapsed >= Duration::from_millis(60), "elapsed {elapsed:?}");
        assert!(elapsed < Duration::from_secs(2), "elapsed {elapsed:?}");
        assert!(read.import.outcome.timed_out());
        assert_eq!(&read.pixels[0..8], &[0xab; 8]);
        assert_eq!(surface.writer_registry().stats().import_timeouts, 1);
        assert!(lock.unlock());
        let read = surface.import_for_read(IOSurfaceContextId(2));
        assert_eq!(read.import.outcome, IOSurfaceImportOutcome::NoExternalWriters);
        assert_eq!(&read.pixels[0..8], &[0xab; 8]);
    }

    #[test]
    fn probe_iosurface_write_lock_bounds_and_completion() {
        // Probe gate (verify/iosurface-import-order):
        // writes outside the allocation copy nothing,
        // unlock completes exactly the lock's
        // submission, and dropping a lock without
        // unlocking completes it too.
        let surface = import_order_surface();
        let total = surface.allocation().total_size;
        let lock = surface.lock_for_write(IOSurfaceContextId(1));
        let writer = lock.writer();
        assert_eq!(surface.writer_registry().pending_writers(), vec![writer]);
        assert!(!lock.write(total, &[1]));
        assert!(!lock.write(total - 2, &[1, 2, 3]));
        assert!(lock.write(total - 2, &[1, 2]));
        assert!(lock.unlock());
        assert_eq!(surface.writer_registry().pending_writer_count(), 0);
        let read = surface.import_for_read(IOSurfaceContextId(2));
        assert_eq!(&read.pixels[total - 2..], &[1, 2]);
        {
            let _dropped = surface.lock_for_write(IOSurfaceContextId(1));
            assert_eq!(surface.writer_registry().pending_writer_count(), 1);
        }
        assert_eq!(surface.writer_registry().pending_writer_count(), 0);
    }
}
