//! MTLTexture storage modes, CPU access, staging, and biplanar
//! plane descriptors.
//!
//! Semantics follow Metal's storage-mode contract (oracle:
//! `docs/reference/metal2vulkan.md` round 8, behavior only):
//!
//! - `Shared`: CPU and GPU share one allocation; the CPU may
//!   read and write it directly.
//! - `Managed`: separate CPU and GPU copies; the CPU may read
//!   and write its copy, and the copies reconcile only at an
//!   explicit synchronize step (`didModifyRange` /
//!   `synchronizeResource` in Metal). CPU writes mark the
//!   texture dirty until a synchronize is recorded.
//! - `Private`: GPU-only. The CPU reaches no Private texture.
//! - `Memoryless`: tile memory only, no backing store. The CPU
//!   reaches no Memoryless texture.
//!
//! `replaceRegion` / `getBytes` on a Private or Memoryless
//! texture fail with a typed refusal naming the storage mode.
//! They never silently succeed against a shadow copy.
//!
//! GPU-resident textures that permit CPU access (Shared and
//! Managed in this host model) move bytes through a staging
//! buffer pool: the copy is submitted as part of the work's own
//! submission, not gated on a command-buffer-ended signal. The
//! pool's idle give-back timer stamps activity at each event's
//! own timestamp (a `fetch_max` on the last-event atomic before
//! the event count increments), never at the time a background
//! pass first observes the event, so a late observation cannot
//! push the give-back past the quiet contract.
//!
//! Biplanar descriptors cover the decoded-video frame shapes
//! (`420v`: luma R8Unorm, chroma RG8Unorm at half resolution;
//! `x420`: luma R16Unorm, chroma RG16Unorm), `RGB8_444_2P`
//! (R8Unorm luma, RG8Unorm chroma, both full resolution),
//! whose render-target backing lives in `rgb8444`, and
//! `RGB8_420_2P` (Metal format 540 over a `420f` IOSurface:
//! R8Unorm luma, RG8Unorm chroma at half resolution), whose
//! render-target backing lives in `two_plane`. Each plane
//! carries a format, a byte offset, and a row pitch. Plane
//! offsets and row pitches use the 256-byte alignment already
//! used for heap placement in this crate (`HEAP_ALIGNMENT`).
//! A surface created without format-modifier support degrades
//! to a copy form whose planes are backed by Private buffers
//! instead of failing creation; CPU writes to a copy-form
//! plane then refuse typed, exactly like a Private texture.
//!
//! This module is descriptor and CPU-access semantics only.
//! GPU execution of biplanar sampling is not claimed anywhere
//! here; capability reporting says so explicitly.

use super::capture::HEAP_ALIGNMENT;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// How a texture's memory is shared between CPU and GPU.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MTLStorageMode {
    Shared,
    Managed,
    Private,
    Memoryless,
}

impl MTLStorageMode {
    pub fn name(self) -> &'static str {
        match self {
            Self::Shared => "Shared",
            Self::Managed => "Managed",
            Self::Private => "Private",
            Self::Memoryless => "Memoryless",
        }
    }

    /// Whether the CPU may touch the texture's bytes at all.
    /// Private and Memoryless textures are GPU-only.
    pub fn cpu_accessible(self) -> bool {
        matches!(self, Self::Shared | Self::Managed)
    }

    /// Whether CPU writes need an explicit synchronize step
    /// before the GPU copy is current.
    pub fn requires_synchronize(self) -> bool {
        matches!(self, Self::Managed)
    }
}

impl fmt::Display for MTLStorageMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// Which CPU operation was attempted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CpuTextureOp {
    ReplaceRegion,
    GetBytes,
}

impl CpuTextureOp {
    pub fn name(self) -> &'static str {
        match self {
            Self::ReplaceRegion => "replaceRegion",
            Self::GetBytes => "getBytes",
        }
    }
}

/// Typed failures for texture CPU access and layout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TextureError {
    /// The CPU reached for a GPU-only texture. Names the
    /// storage mode and the operation, per Metal semantics.
    CpuAccessRefused {
        storage_mode: MTLStorageMode,
        operation: CpuTextureOp,
    },
    /// A region falls outside the texture (or plane).
    RegionOutOfBounds {
        x: u32,
        y: u32,
        width: u32,
        height: u32,
        texture_width: u32,
        texture_height: u32,
    },
    /// The caller's row pitch cannot hold one region row.
    RowPitchTooSmall {
        bytes_per_row: usize,
        minimum: usize,
    },
    /// The caller's byte slice is shorter than the region needs.
    BytesTooShort { provided: usize, needed: usize },
    /// A zero-sized texture or plane was requested.
    InvalidSize { width: u32, height: u32 },
    /// Plane index outside the surface's plane count.
    UnknownPlane { plane: usize, plane_count: usize },
}

impl fmt::Display for TextureError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CpuAccessRefused {
                storage_mode,
                operation,
            } => write!(
                f,
                "{} refused: the CPU reaches no Private or Memoryless texture (storage mode {})",
                operation.name(),
                storage_mode
            ),
            Self::RegionOutOfBounds {
                x,
                y,
                width,
                height,
                texture_width,
                texture_height,
            } => write!(
                f,
                "region ({x},{y}) {width}x{height} exceeds texture {texture_width}x{texture_height}"
            ),
            Self::RowPitchTooSmall {
                bytes_per_row,
                minimum,
            } => write!(
                f,
                "bytesPerRow {bytes_per_row} is below the region row minimum {minimum}"
            ),
            Self::BytesTooShort { provided, needed } => {
                write!(
                    f,
                    "byte slice holds {provided} bytes, region needs {needed}"
                )
            }
            Self::InvalidSize { width, height } => {
                write!(f, "invalid texture size {width}x{height}")
            }
            Self::UnknownPlane { plane, plane_count } => {
                write!(
                    f,
                    "plane {plane} does not exist; surface has {plane_count} planes"
                )
            }
        }
    }
}

impl std::error::Error for TextureError {}

/// One rectangular region of a texture, in texels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MTLRegion {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl MTLRegion {
    pub fn new(x: u32, y: u32, width: u32, height: u32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn full(width: u32, height: u32) -> Self {
        Self::new(0, 0, width, height)
    }

    pub(crate) fn check_inside_pub(&self, texture_width: u32, texture_height: u32) -> Result<(), TextureError> {
        let inside = self.width > 0
            && self.height > 0
            && self
                .x
                .checked_add(self.width)
                .is_some_and(|r| r <= texture_width)
            && self
                .y
                .checked_add(self.height)
                .is_some_and(|b| b <= texture_height);
        if inside {
            Ok(())
        } else {
            Err(TextureError::RegionOutOfBounds {
                x: self.x,
                y: self.y,
                width: self.width,
                height: self.height,
                texture_width,
                texture_height,
            })
        }
    }
}

/// Texture creation descriptor: size, format, storage mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MTLTextureDescriptor {
    pub width: u32,
    pub height: u32,
    pub pixel_format: String,
    pub storage_mode: MTLStorageMode,
    pub bytes_per_texel: usize,
}

impl MTLTextureDescriptor {
    /// A descriptor with the default (Shared) storage mode,
    /// matching the texture shape this crate had before storage
    /// modes existed.
    pub fn new(width: u32, height: u32, pixel_format: &str) -> Self {
        Self {
            width,
            height,
            pixel_format: pixel_format.to_string(),
            storage_mode: MTLStorageMode::Shared,
            bytes_per_texel: 4,
        }
    }

    pub fn with_storage_mode(mut self, mode: MTLStorageMode) -> Self {
        self.storage_mode = mode;
        self
    }

    pub fn with_bytes_per_texel(mut self, bytes_per_texel: usize) -> Self {
        self.bytes_per_texel = bytes_per_texel;
        self
    }

    /// Row pitch of the tightly packed host backing store.
    pub fn row_pitch(&self) -> usize {
        self.width as usize * self.bytes_per_texel
    }
}

fn align_up(value: usize, alignment: usize) -> usize {
    value.div_ceil(alignment) * alignment
}

/// Refuse CPU access to a GPU-only texture, typed.
pub fn check_cpu_access(mode: MTLStorageMode, op: CpuTextureOp) -> Result<(), TextureError> {
    if mode.cpu_accessible() {
        Ok(())
    } else {
        Err(TextureError::CpuAccessRefused {
            storage_mode: mode,
            operation: op,
        })
    }
}

/// Copy `bytes` (rows of `bytes_per_row`) into a tightly
/// packed backing store at `region`. Shared by the texture
/// and plane paths so both enforce identical bounds.
pub(crate) fn copy_into_region(
    backing: &mut [u8],
    backing_row_pitch: usize,
    bytes_per_texel: usize,
    texture_width: u32,
    texture_height: u32,
    region: MTLRegion,
    bytes: &[u8],
    bytes_per_row: usize,
) -> Result<(), TextureError> {
    region.check_inside_pub(texture_width, texture_height)?;
    let row_bytes = region.width as usize * bytes_per_texel;
    if bytes_per_row < row_bytes {
        return Err(TextureError::RowPitchTooSmall {
            bytes_per_row,
            minimum: row_bytes,
        });
    }
    let needed = bytes_per_row * (region.height as usize - 1) + row_bytes;
    if bytes.len() < needed {
        return Err(TextureError::BytesTooShort {
            provided: bytes.len(),
            needed,
        });
    }
    for row in 0..region.height as usize {
        let src = row * bytes_per_row;
        let dst =
            (region.y as usize + row) * backing_row_pitch + region.x as usize * bytes_per_texel;
        backing[dst..dst + row_bytes].copy_from_slice(&bytes[src..src + row_bytes]);
    }
    Ok(())
}

/// Copy `region` out of a tightly packed backing store into
/// `out` (rows of `bytes_per_row`).
pub(crate) fn copy_out_of_region(
    backing: &[u8],
    backing_row_pitch: usize,
    bytes_per_texel: usize,
    texture_width: u32,
    texture_height: u32,
    region: MTLRegion,
    out: &mut [u8],
    bytes_per_row: usize,
) -> Result<(), TextureError> {
    region.check_inside_pub(texture_width, texture_height)?;
    let row_bytes = region.width as usize * bytes_per_texel;
    if bytes_per_row < row_bytes {
        return Err(TextureError::RowPitchTooSmall {
            bytes_per_row,
            minimum: row_bytes,
        });
    }
    let needed = bytes_per_row * (region.height as usize - 1) + row_bytes;
    if out.len() < needed {
        return Err(TextureError::BytesTooShort {
            provided: out.len(),
            needed,
        });
    }
    for row in 0..region.height as usize {
        let src =
            (region.y as usize + row) * backing_row_pitch + region.x as usize * bytes_per_texel;
        let dst = row * bytes_per_row;
        out[dst..dst + row_bytes].copy_from_slice(&backing[src..src + row_bytes]);
    }
    Ok(())
}

// ---------------------------------------------------------------
// Staging pool with event-timestamp quiet time
// ---------------------------------------------------------------

/// Quiet period after the last event before idle staging
/// buffers are given back.
pub const STAGING_QUIET_PERIOD: Duration = Duration::from_secs(1);

/// One staging buffer borrowed from the pool.
#[derive(Debug)]
pub struct StagingBuffer {
    pub data: Vec<u8>,
}

/// A pool of staging buffers for CPU↔GPU texture copies.
///
/// Activity is stamped at each event's own timestamp: every
/// staging submission raises `last_event_ms` with `fetch_max`
/// *before* incrementing the event count, so any observer that
/// reads the count also reads a timestamp no older than the
/// events behind it. The give-back deadline is computed from
/// the later of the last event time and the last command
/// buffer end — never from when a background pass happens to
/// observe the change. A staging copy submits through the
/// work's own submission and produces no command-buffer-ended
/// signal, which is exactly the event shape this rule covers.
#[derive(Debug)]
pub struct StagingPool {
    buffers: Mutex<Vec<Vec<u8>>>,
    last_event_ms: AtomicU64,
    event_count: AtomicU64,
    last_command_buffer_end_ms: AtomicU64,
    quiet_period_ms: u64,
    epoch: Instant,
    submissions: AtomicU64,
}

impl Default for StagingPool {
    fn default() -> Self {
        Self::new()
    }
}

impl StagingPool {
    pub fn new() -> Self {
        Self::with_quiet_period(STAGING_QUIET_PERIOD)
    }

    pub fn with_quiet_period(quiet_period: Duration) -> Self {
        Self {
            buffers: Mutex::new(Vec::new()),
            last_event_ms: AtomicU64::new(0),
            event_count: AtomicU64::new(0),
            last_command_buffer_end_ms: AtomicU64::new(0),
            quiet_period_ms: quiet_period.as_millis() as u64,
            epoch: Instant::now(),
            submissions: AtomicU64::new(0),
        }
    }

    fn now_ms(&self) -> u64 {
        self.epoch.elapsed().as_millis() as u64
    }

    /// Stamp one event at its own time. The timestamp lands
    /// before the count increments, so a pass that sees the
    /// new count cannot read a stale quiet start.
    pub fn record_event_at(&self, event_ms: u64) {
        self.last_event_ms.fetch_max(event_ms, Ordering::SeqCst);
        self.event_count.fetch_add(1, Ordering::SeqCst);
    }

    /// Stamp one event at the current clock.
    pub fn record_event(&self) {
        self.record_event_at(self.now_ms());
    }

    /// Record a command buffer ending at its own time.
    pub fn record_command_buffer_end_at(&self, end_ms: u64) {
        self.last_command_buffer_end_ms
            .fetch_max(end_ms, Ordering::SeqCst);
        self.record_event_at(end_ms);
    }

    pub fn event_count(&self) -> u64 {
        self.event_count.load(Ordering::SeqCst)
    }

    pub fn last_event_ms(&self) -> u64 {
        self.last_event_ms.load(Ordering::SeqCst)
    }

    /// The moment idle buffers may be given back: one quiet
    /// period after the later of the last event and the last
    /// command buffer end. Both inputs are event timestamps,
    /// so the result is independent of observation time.
    pub fn give_back_deadline_ms(&self) -> u64 {
        let quiet_start = self
            .last_event_ms
            .load(Ordering::SeqCst)
            .max(self.last_command_buffer_end_ms.load(Ordering::SeqCst));
        quiet_start + self.quiet_period_ms
    }

    /// Whether the pool has been quiet long enough at `now_ms`
    /// to give its idle buffers back.
    pub fn give_back_due_at(&self, now_ms: u64) -> bool {
        now_ms >= self.give_back_deadline_ms()
    }

    /// Give back idle buffers when due at `now_ms`; returns
    /// how many buffers were released. A pass waking at an
    /// old timer recomputes from the event timestamps and
    /// simply finds nothing due yet.
    pub fn give_back_idle_at(&self, now_ms: u64) -> usize {
        if !self.give_back_due_at(now_ms) {
            return 0;
        }
        let mut buffers = self.buffers.lock().unwrap();
        let released = buffers.len();
        buffers.clear();
        released
    }

    /// Borrow a staging buffer of at least `size` bytes,
    /// reusing a pooled one when available. Borrowing is a
    /// staging event stamped at its own time.
    pub fn acquire(&self, size: usize) -> StagingBuffer {
        self.record_event();
        let mut buffers = self.buffers.lock().unwrap();
        let mut data = buffers.pop().unwrap_or_default();
        data.resize(size, 0);
        StagingBuffer { data }
    }

    /// Return a staging buffer to the pool.
    pub fn release(&self, buffer: StagingBuffer) {
        self.record_event();
        self.buffers.lock().unwrap().push(buffer.data);
    }

    /// Count one staging submission. The copy rides the
    /// work's own submission; no command-buffer-ended signal
    /// is required or assumed.
    pub fn note_submission(&self) {
        self.record_event();
        self.submissions.fetch_add(1, Ordering::SeqCst);
    }

    pub fn submissions(&self) -> u64 {
        self.submissions.load(Ordering::SeqCst)
    }

    pub fn pooled_buffers(&self) -> usize {
        self.buffers.lock().unwrap().len()
    }
}

// ---------------------------------------------------------------
// Biplanar plane descriptors (video-frame shapes)
// ---------------------------------------------------------------

/// A two-plane YCbCr surface format. The video shapes carry
/// full-resolution luma and half-resolution chroma;
/// `RGB8_444_2P` carries both planes at full resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BiplanarFormat {
    /// `420v`: luma R8Unorm, chroma RG8Unorm.
    Video420v,
    /// `x420`: luma R16Unorm, chroma RG16Unorm.
    VideoX420,
    /// `RGB8_444_2P`: luma R8Unorm, chroma RG8Unorm, both
    /// planes full resolution. Renderable through the
    /// RGBA32Float backing in `rgb8444`.
    Rgb8444,
    /// `RGB8_420_2P` (Metal pixel format 540): luma R8Unorm
    /// at full resolution, chroma RG8Unorm at half
    /// resolution, over a `420f` IOSurface. Renderable
    /// through the RGBA32Float backing in `two_plane`.
    Rgb8420,
}

impl BiplanarFormat {
    pub fn name(self) -> &'static str {
        match self {
            Self::Video420v => "420v",
            Self::VideoX420 => "x420",
            Self::Rgb8444 => "RGB8_444_2P",
            Self::Rgb8420 => "RGB8_420_2P",
        }
    }

    /// Metal `MTLPixelFormat` raw value, where this crate
    /// records one. Only `RGB8_420_2P` (540) is recorded;
    /// the video shapes are IOSurface formats, not Metal
    /// pixel formats.
    pub fn metal_pixel_format_value(self) -> Option<u32> {
        match self {
            Self::Rgb8420 => Some(540),
            _ => None,
        }
    }

    /// IOSurface pixel-format FourCC the planes arrive
    /// under, where known: `420v`/`x420` video frames and
    /// the full-range `420f` surface under `RGB8_420_2P`.
    pub fn iosurface_fourcc(self) -> Option<&'static str> {
        match self {
            Self::Video420v => Some("420v"),
            Self::VideoX420 => Some("x420"),
            Self::Rgb8420 => Some("420f"),
            Self::Rgb8444 => None,
        }
    }

    /// (luma format, luma bytes/texel, chroma format,
    /// chroma bytes/texel).
    fn plane_formats(self) -> (&'static str, usize, &'static str, usize) {
        match self {
            Self::Video420v => ("R8Unorm", 1, "RG8Unorm", 2),
            Self::VideoX420 => ("R16Unorm", 2, "RG16Unorm", 4),
            Self::Rgb8444 => ("R8Unorm", 1, "RG8Unorm", 2),
            Self::Rgb8420 => ("R8Unorm", 1, "RG8Unorm", 2),
        }
    }
}

/// One plane of a biplanar surface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MTLPlaneDescriptor {
    pub plane: usize,
    pub pixel_format: String,
    pub width: u32,
    pub height: u32,
    pub bytes_per_texel: usize,
    /// Byte offset of this plane in the surface allocation.
    pub byte_offset: usize,
    /// Bytes between row starts, 256-aligned like heap
    /// placement in this crate.
    pub row_pitch: usize,
    /// Total bytes the plane occupies, padding included.
    pub byte_size: usize,
    pub storage_mode: MTLStorageMode,
}

/// Plane layout for a `width`×`height` biplanar frame. Luma
/// sits at offset 0; chroma follows at the next 256-aligned
/// offset, at half width and half height (rounded up).
pub fn biplanar_plane_descriptors(
    format: BiplanarFormat,
    width: u32,
    height: u32,
    storage_mode: MTLStorageMode,
) -> Result<Vec<MTLPlaneDescriptor>, TextureError> {
    if width == 0 || height == 0 {
        return Err(TextureError::InvalidSize { width, height });
    }
    let (luma_format, luma_bpt, chroma_format, chroma_bpt) = format.plane_formats();
    // 4:4:4 chroma is full resolution; the 4:2:0 video
    // shapes subsample chroma by two in both axes.
    let (chroma_width, chroma_height) = match format {
        BiplanarFormat::Rgb8444 => (width, height),
        _ => (width.div_ceil(2), height.div_ceil(2)),
    };
    let luma_pitch = align_up(width as usize * luma_bpt, HEAP_ALIGNMENT);
    let luma_size = luma_pitch * height as usize;
    let chroma_pitch = align_up(chroma_width as usize * chroma_bpt, HEAP_ALIGNMENT);
    let chroma_offset = align_up(luma_size, HEAP_ALIGNMENT);
    let chroma_size = chroma_pitch * chroma_height as usize;
    Ok(vec![
        MTLPlaneDescriptor {
            plane: 0,
            pixel_format: luma_format.to_string(),
            width,
            height,
            bytes_per_texel: luma_bpt,
            byte_offset: 0,
            row_pitch: luma_pitch,
            byte_size: luma_size,
            storage_mode,
        },
        MTLPlaneDescriptor {
            plane: 1,
            pixel_format: chroma_format.to_string(),
            width: chroma_width,
            height: chroma_height,
            bytes_per_texel: chroma_bpt,
            byte_offset: chroma_offset,
            row_pitch: chroma_pitch,
            byte_size: chroma_size,
            storage_mode,
        },
    ])
}

/// How a biplanar surface is backed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SurfaceForm {
    /// Planes live in the surface allocation directly; CPU
    /// access follows the requested storage mode.
    Native,
    /// No format-modifier support: each plane is a texture
    /// over a Private buffer. Creation succeeds; CPU access
    /// to the planes refuses typed.
    Copy,
}

/// A biplanar surface: plane descriptors plus per-plane
/// backing bytes in the host model.
#[derive(Debug, Clone)]
pub struct MTLBiplanarSurface {
    pub id: u32,
    pub format: BiplanarFormat,
    pub width: u32,
    pub height: u32,
    pub form: SurfaceForm,
    pub planes: Vec<MTLPlaneDescriptor>,
    backing: Vec<Vec<u8>>,
    synchronize_count: u64,
    needs_synchronize: bool,
}

impl MTLBiplanarSurface {
    /// Create a surface. Without format-modifier support the
    /// surface takes the copy form (Private-backed planes)
    /// rather than failing creation.
    pub fn new(
        id: u32,
        format: BiplanarFormat,
        width: u32,
        height: u32,
        requested_storage_mode: MTLStorageMode,
        format_modifier_supported: bool,
    ) -> Result<Self, TextureError> {
        let (form, plane_mode) = if format_modifier_supported {
            (SurfaceForm::Native, requested_storage_mode)
        } else {
            (SurfaceForm::Copy, MTLStorageMode::Private)
        };
        let planes = biplanar_plane_descriptors(format, width, height, plane_mode)?;
        let backing = planes
            .iter()
            .map(|p| vec![0u8; p.row_pitch * p.height as usize])
            .collect();
        Ok(Self {
            id,
            format,
            width,
            height,
            form,
            planes,
            backing,
            synchronize_count: 0,
            needs_synchronize: false,
        })
    }

    pub fn plane(&self, plane: usize) -> Result<&MTLPlaneDescriptor, TextureError> {
        self.planes.get(plane).ok_or(TextureError::UnknownPlane {
            plane,
            plane_count: self.planes.len(),
        })
    }

    pub fn total_byte_size(&self) -> usize {
        self.planes
            .last()
            .map(|p| p.byte_offset + p.byte_size)
            .unwrap_or(0)
    }

    /// CPU write into one plane. Copy-form planes are
    /// Private-backed, so this refuses typed there.
    pub fn replace_region_plane(
        &mut self,
        plane: usize,
        region: MTLRegion,
        bytes: &[u8],
        bytes_per_row: usize,
    ) -> Result<(), TextureError> {
        let desc = self.plane(plane)?.clone();
        check_cpu_access(desc.storage_mode, CpuTextureOp::ReplaceRegion)?;
        copy_into_region(
            &mut self.backing[plane],
            desc.row_pitch,
            desc.bytes_per_texel,
            desc.width,
            desc.height,
            region,
            bytes,
            bytes_per_row,
        )?;
        if desc.storage_mode.requires_synchronize() {
            self.needs_synchronize = true;
        }
        Ok(())
    }

    /// CPU read from one plane.
    pub fn get_bytes_plane(
        &self,
        plane: usize,
        region: MTLRegion,
        out: &mut [u8],
        bytes_per_row: usize,
    ) -> Result<(), TextureError> {
        let desc = self.plane(plane)?.clone();
        check_cpu_access(desc.storage_mode, CpuTextureOp::GetBytes)?;
        copy_out_of_region(
            &self.backing[plane],
            desc.row_pitch,
            desc.bytes_per_texel,
            desc.width,
            desc.height,
            region,
            out,
            bytes_per_row,
        )
    }

    /// Record the Managed synchronize step for this surface.
    pub fn synchronize(&mut self) {
        self.synchronize_count += 1;
        self.needs_synchronize = false;
    }

    pub fn synchronize_count(&self) -> u64 {
        self.synchronize_count
    }

    pub fn needs_synchronize(&self) -> bool {
        self.needs_synchronize
    }
}

/// Honest capability statement for the texture surface.
/// Biplanar support is descriptor + CPU-access semantics;
/// GPU sampling of biplanar planes is not implemented and
/// is reported as such.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextureCapabilities {
    pub storage_modes: Vec<&'static str>,
    pub cpu_access_refusals: bool,
    pub staging_pool: bool,
    pub biplanar_formats: Vec<&'static str>,
    pub biplanar_gpu_sampling: bool,
    pub biplanar_note: &'static str,
}

pub fn texture_capabilities() -> TextureCapabilities {
    TextureCapabilities {
        storage_modes: vec!["Shared", "Managed", "Private", "Memoryless"],
        cpu_access_refusals: true,
        staging_pool: true,
        biplanar_formats: vec!["420v", "x420", "RGB8_444_2P", "RGB8_420_2P"],
        biplanar_gpu_sampling: false,
        biplanar_note: "descriptor and CPU-access semantics only; no GPU biplanar sampling",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_and_memoryless_refuse_cpu_access_typed() {
        for mode in [MTLStorageMode::Private, MTLStorageMode::Memoryless] {
            for op in [CpuTextureOp::ReplaceRegion, CpuTextureOp::GetBytes] {
                let err = check_cpu_access(mode, op).unwrap_err();
                assert_eq!(
                    err,
                    TextureError::CpuAccessRefused {
                        storage_mode: mode,
                        operation: op
                    }
                );
                let text = err.to_string();
                assert!(
                    text.contains("the CPU reaches no Private or Memoryless texture"),
                    "{text}"
                );
                assert!(text.contains(mode.name()), "{text}");
            }
        }
        assert!(check_cpu_access(MTLStorageMode::Shared, CpuTextureOp::GetBytes).is_ok());
        assert!(check_cpu_access(MTLStorageMode::Managed, CpuTextureOp::ReplaceRegion).is_ok());
    }

    #[test]
    fn late_observation_quiet_time_runs_from_event() {
        // Force the late-observation order: the staging event
        // happens at t=1000ms and wakes no observer; the pool
        // pass first looks at t=5000ms. The give-back deadline
        // must be event time + quiet period (2000ms), not
        // observation time + quiet period (6000ms).
        let pool = StagingPool::with_quiet_period(Duration::from_millis(1000));
        pool.record_event_at(1000);
        // The pass observes the count change only now, at 5000.
        assert_eq!(pool.event_count(), 1);
        assert_eq!(pool.last_event_ms(), 1000);
        assert_eq!(pool.give_back_deadline_ms(), 2000);
        assert!(pool.give_back_due_at(5000));
        // A deadline stamped at observation would not be due
        // until 6000; prove ours is due at 2000 exactly.
        assert!(!pool.give_back_due_at(1999));
        assert!(pool.give_back_due_at(2000));
    }

    #[test]
    fn give_back_uses_later_of_event_and_command_buffer_end() {
        let pool = StagingPool::with_quiet_period(Duration::from_millis(1000));
        pool.record_event_at(1000);
        pool.record_command_buffer_end_at(1500);
        assert_eq!(pool.give_back_deadline_ms(), 2500);
        // An earlier-timestamped event arriving after cannot
        // move the quiet start backwards (fetch_max).
        pool.record_event_at(1200);
        assert_eq!(pool.give_back_deadline_ms(), 2500);
        assert_eq!(pool.event_count(), 3);
    }

    #[test]
    fn staging_pool_reuses_buffers_and_releases_when_quiet() {
        let pool = StagingPool::with_quiet_period(Duration::from_millis(1000));
        let buf = pool.acquire(64);
        pool.release(buf);
        assert_eq!(pool.pooled_buffers(), 1);
        let buf = pool.acquire(128);
        assert_eq!(buf.data.len(), 128);
        pool.release(buf);
        // Not quiet yet at the event time; due one period on.
        let last = pool.last_event_ms();
        assert_eq!(pool.give_back_idle_at(last), 0);
        assert_eq!(pool.give_back_idle_at(last + 1000), 1);
        assert_eq!(pool.pooled_buffers(), 0);
    }

    #[test]
    fn plane_layout_420v() {
        // 640x480: luma rows 640B -> pitch 768 (256-aligned);
        // luma size 768*480 = 368640. Chroma 320x240 RG8:
        // rows 640B -> pitch 768; offset align256(368640) =
        // 368640 (already aligned: 368640/256 = 1440).
        let planes =
            biplanar_plane_descriptors(BiplanarFormat::Video420v, 640, 480, MTLStorageMode::Shared)
                .unwrap();
        assert_eq!(planes.len(), 2);
        assert_eq!(planes[0].pixel_format, "R8Unorm");
        assert_eq!(planes[0].byte_offset, 0);
        assert_eq!(planes[0].row_pitch, 768);
        assert_eq!(planes[0].byte_size, 768 * 480);
        assert_eq!(planes[1].pixel_format, "RG8Unorm");
        assert_eq!(planes[1].width, 320);
        assert_eq!(planes[1].height, 240);
        assert_eq!(planes[1].row_pitch, 768);
        assert_eq!(planes[1].byte_offset, 368_640);
        assert_eq!(planes[1].byte_size, 768 * 240);
    }

    #[test]
    fn plane_layout_rgb8444_full_resolution() {
        let planes =
            biplanar_plane_descriptors(BiplanarFormat::Rgb8444, 641, 481, MTLStorageMode::Shared)
                .unwrap();
        assert_eq!(planes[0].pixel_format, "R8Unorm");
        assert_eq!((planes[0].width, planes[0].height), (641, 481));
        assert_eq!(planes[1].pixel_format, "RG8Unorm");
        // 4:4:4: chroma is full resolution, not subsampled.
        assert_eq!((planes[1].width, planes[1].height), (641, 481));
        assert_eq!(planes[1].bytes_per_texel, 2);
        assert_eq!(BiplanarFormat::Rgb8444.name(), "RGB8_444_2P");
    }

    #[test]
    fn plane_layout_rgb8420_odd_dimensions() {
        // 15x9: luma 15x9 R8, pitch 256, size 2304. Chroma
        // ceil(15/2)=8 x ceil(9/2)=5 RG8, pitch 256, offset
        // 2304, size 1280.
        let planes =
            biplanar_plane_descriptors(BiplanarFormat::Rgb8420, 15, 9, MTLStorageMode::Shared)
                .unwrap();
        assert_eq!(planes[0].pixel_format, "R8Unorm");
        assert_eq!((planes[0].width, planes[0].height), (15, 9));
        assert_eq!(planes[0].row_pitch, 256);
        assert_eq!(planes[0].byte_size, 2304);
        assert_eq!(planes[1].pixel_format, "RG8Unorm");
        assert_eq!((planes[1].width, planes[1].height), (8, 5));
        assert_eq!(planes[1].byte_offset, 2304);
        assert_eq!(planes[1].byte_size, 1280);
        assert_eq!(BiplanarFormat::Rgb8420.name(), "RGB8_420_2P");
        assert_eq!(BiplanarFormat::Rgb8420.metal_pixel_format_value(), Some(540));
        assert_eq!(BiplanarFormat::Rgb8420.iosurface_fourcc(), Some("420f"));
    }

    #[test]
    fn plane_layout_x420_odd_dimensions() {
        // 641x481: luma R16 rows 1282B -> pitch 1536;
        // size 1536*481 = 738816. Chroma 321x241 RG16 rows
        // 1284B -> pitch 1536; offset align256(738816) =
        // 738816 (738816/256 = 2886).
        let planes =
            biplanar_plane_descriptors(BiplanarFormat::VideoX420, 641, 481, MTLStorageMode::Shared)
                .unwrap();
        assert_eq!(planes[0].pixel_format, "R16Unorm");
        assert_eq!(planes[0].row_pitch, 1536);
        assert_eq!(planes[0].byte_size, 1536 * 481);
        assert_eq!(planes[1].pixel_format, "RG16Unorm");
        assert_eq!(planes[1].width, 321);
        assert_eq!(planes[1].height, 241);
        assert_eq!(planes[1].row_pitch, 1536);
        assert_eq!(planes[1].byte_offset, 738_816);
        assert_eq!(planes[1].byte_size, 1536 * 241);
        // Small frame: pitches still 256-aligned.
        let small =
            biplanar_plane_descriptors(BiplanarFormat::Video420v, 4, 4, MTLStorageMode::Shared)
                .unwrap();
        assert_eq!(small[0].row_pitch, 256);
        assert_eq!(small[0].byte_size, 1024);
        assert_eq!(small[1].byte_offset, 1024);
        assert_eq!(small[1].row_pitch, 256);
    }

    #[test]
    fn copy_form_degrades_and_refuses_cpu_writes() {
        // No format modifiers: creation succeeds in copy form,
        // planes are Private-backed, CPU writes refuse typed.
        let mut surface = MTLBiplanarSurface::new(
            7,
            BiplanarFormat::Video420v,
            64,
            64,
            MTLStorageMode::Shared,
            false,
        )
        .unwrap();
        assert_eq!(surface.form, SurfaceForm::Copy);
        assert!(surface
            .planes
            .iter()
            .all(|p| p.storage_mode == MTLStorageMode::Private));
        let err = surface
            .replace_region_plane(0, MTLRegion::full(64, 64), &[0u8; 64 * 64], 64)
            .unwrap_err();
        assert_eq!(
            err,
            TextureError::CpuAccessRefused {
                storage_mode: MTLStorageMode::Private,
                operation: CpuTextureOp::ReplaceRegion
            }
        );
        let mut out = vec![0u8; 64 * 64];
        assert!(matches!(
            surface.get_bytes_plane(1, MTLRegion::full(32, 32), &mut out, 64),
            Err(TextureError::CpuAccessRefused { .. })
        ));
    }

    #[test]
    fn native_surface_plane_round_trip_and_managed_sync() {
        let mut surface = MTLBiplanarSurface::new(
            8,
            BiplanarFormat::VideoX420,
            8,
            8,
            MTLStorageMode::Managed,
            true,
        )
        .unwrap();
        assert_eq!(surface.form, SurfaceForm::Native);
        // Luma R16: 8 texels * 2 bytes = 16 bytes per row.
        let luma: Vec<u8> = (0..128u8).collect();
        surface
            .replace_region_plane(0, MTLRegion::full(8, 8), &luma, 16)
            .unwrap();
        assert!(surface.needs_synchronize());
        let mut out = vec![0u8; 128];
        surface
            .get_bytes_plane(0, MTLRegion::full(8, 8), &mut out, 16)
            .unwrap();
        assert_eq!(out, luma);
        surface.synchronize();
        assert!(!surface.needs_synchronize());
        assert_eq!(surface.synchronize_count(), 1);
        assert!(matches!(
            surface.plane(2),
            Err(TextureError::UnknownPlane {
                plane: 2,
                plane_count: 2
            })
        ));
    }

    #[test]
    fn region_bounds_and_pitch_are_checked() {
        let mut surface = MTLBiplanarSurface::new(
            9,
            BiplanarFormat::Video420v,
            8,
            8,
            MTLStorageMode::Shared,
            true,
        )
        .unwrap();
        assert!(matches!(
            surface.replace_region_plane(0, MTLRegion::new(4, 0, 8, 8), &[0u8; 64], 8),
            Err(TextureError::RegionOutOfBounds { .. })
        ));
        assert!(matches!(
            surface.replace_region_plane(0, MTLRegion::full(8, 8), &[0u8; 64], 4),
            Err(TextureError::RowPitchTooSmall { .. })
        ));
        assert!(matches!(
            surface.replace_region_plane(0, MTLRegion::full(8, 8), &[0u8; 10], 8),
            Err(TextureError::BytesTooShort { .. })
        ));
        assert!(matches!(
            biplanar_plane_descriptors(BiplanarFormat::Video420v, 0, 8, MTLStorageMode::Shared),
            Err(TextureError::InvalidSize { .. })
        ));
    }

    #[test]
    fn texture_private_and_memoryless_refuse_replace_and_get() {
        use crate::{MTLDevice, MTLTextureDescriptor};
        let device = MTLDevice::default_device();
        for mode in [MTLStorageMode::Private, MTLStorageMode::Memoryless] {
            let desc = MTLTextureDescriptor::new(4, 4, "R8Unorm")
                .with_storage_mode(mode)
                .with_bytes_per_texel(1);
            let mut tex = device.new_texture_with_descriptor(1, &desc).unwrap();
            assert_eq!(
                tex.replace_region(MTLRegion::full(4, 4), &[1u8; 16], 4),
                Err(TextureError::CpuAccessRefused {
                    storage_mode: mode,
                    operation: CpuTextureOp::ReplaceRegion
                })
            );
            let mut out = [0u8; 16];
            assert_eq!(
                tex.get_bytes(MTLRegion::full(4, 4), &mut out, 4),
                Err(TextureError::CpuAccessRefused {
                    storage_mode: mode,
                    operation: CpuTextureOp::GetBytes
                })
            );
            // Refused writes leave the backing untouched.
            assert!(tex.raw_pixels().iter().all(|b| *b == 0));
        }
    }

    #[test]
    fn texture_shared_staging_round_trip() {
        use crate::{MTLDevice, MTLTextureDescriptor};
        let device = MTLDevice::default_device();
        let desc =
            MTLTextureDescriptor::new(4, 2, "RGBA8Unorm").with_storage_mode(MTLStorageMode::Shared);
        let mut tex = device.new_texture_with_descriptor(2, &desc).unwrap();
        let pool = StagingPool::new();
        // 4x2 RGBA = 16 bytes/row, 32 total, with a padded
        // source pitch of 20 to prove pitch handling.
        let mut src = vec![0u8; 20 * 2];
        for (i, b) in src.iter_mut().enumerate() {
            *b = i as u8;
        }
        tex.replace_region_via_staging(&pool, MTLRegion::full(4, 2), &src, 20)
            .unwrap();
        assert_eq!(tex.staging_submissions(), 1);
        assert_eq!(pool.submissions(), 1);
        let mut out = vec![0u8; 20 * 2];
        tex.get_bytes_via_staging(&pool, MTLRegion::full(4, 2), &mut out, 20)
            .unwrap();
        assert_eq!(&out[..16], &src[..16]);
        assert_eq!(&out[20..36], &src[20..36]);
        // Sub-region write lands at the right texels.
        tex.replace_region(MTLRegion::new(1, 1, 2, 1), &[9, 9, 9, 9, 8, 8, 8, 8], 8)
            .unwrap();
        assert_eq!(tex.pixel(1, 1), Some([9, 9, 9, 9]));
        assert_eq!(tex.pixel(2, 1), Some([8, 8, 8, 8]));
    }

    #[test]
    fn texture_managed_synchronize_is_recorded() {
        use crate::{MTLDevice, MTLTextureDescriptor, VulkanCommand};
        let device = MTLDevice::default_device();
        let desc = MTLTextureDescriptor::new(2, 2, "RGBA8Unorm")
            .with_storage_mode(MTLStorageMode::Managed);
        let mut tex = device.new_texture_with_descriptor(3, &desc).unwrap();
        assert!(!tex.needs_synchronize());
        tex.replace_region(MTLRegion::full(2, 2), &[7u8; 16], 8)
            .unwrap();
        assert!(tex.needs_synchronize());
        // The blit encoder records the synchronize step.
        let mut queue = device.new_command_queue();
        let mut buffer = queue.make_command_buffer();
        {
            let mut blit = buffer.blit_command_encoder();
            blit.synchronize_texture(&mut tex);
            blit.end_encoding();
        }
        assert!(!tex.needs_synchronize());
        assert_eq!(tex.synchronize_count(), 1);
        assert!(buffer
            .commands()
            .contains(&VulkanCommand::SynchronizeTexture { texture_id: 3 }));
        // A second write re-dirties; a direct synchronize clears.
        tex.replace_region(MTLRegion::full(2, 2), &[3u8; 16], 8)
            .unwrap();
        assert!(tex.needs_synchronize());
        tex.synchronize();
        assert_eq!(tex.synchronize_count(), 2);
        assert!(!tex.needs_synchronize());
    }

    #[test]
    fn blit_staging_records_and_refuses_typed() {
        use crate::{MTLDevice, MTLTextureDescriptor, VulkanCommand};
        let device = MTLDevice::default_device();
        let pool = StagingPool::new();
        let mut queue = device.new_command_queue();
        let mut buffer = queue.make_command_buffer();
        let shared = MTLTextureDescriptor::new(2, 2, "RGBA8Unorm");
        let mut tex = device.new_texture_with_descriptor(4, &shared).unwrap();
        let private = MTLTextureDescriptor::new(2, 2, "RGBA8Unorm")
            .with_storage_mode(MTLStorageMode::Private);
        let mut ptex = device.new_texture_with_descriptor(5, &private).unwrap();
        {
            let mut blit = buffer.blit_command_encoder();
            blit.upload_via_staging(&pool, &mut tex, MTLRegion::full(2, 2), &[5u8; 16], 8)
                .unwrap();
            let mut out = [0u8; 16];
            blit.readback_via_staging(&pool, &tex, MTLRegion::full(2, 2), &mut out, 8)
                .unwrap();
            assert_eq!(out, [5u8; 16]);
            assert!(matches!(
                blit.upload_via_staging(&pool, &mut ptex, MTLRegion::full(2, 2), &[5u8; 16], 8),
                Err(TextureError::CpuAccessRefused { .. })
            ));
            blit.end_encoding();
        }
        // Exactly the two successful staging copies recorded;
        // the refused one recorded nothing.
        let staging: Vec<_> = buffer
            .commands()
            .iter()
            .filter(|c| matches!(c, VulkanCommand::StagingCopy { .. }))
            .collect();
        assert_eq!(staging.len(), 2);
    }

    #[test]
    fn capabilities_report_biplanar_honestly() {
        let caps = texture_capabilities();
        assert_eq!(
            caps.biplanar_formats,
            vec!["420v", "x420", "RGB8_444_2P", "RGB8_420_2P"]
        );
        assert!(!caps.biplanar_gpu_sampling);
        assert!(caps.cpu_access_refusals);
        assert!(caps.staging_pool);
    }
}
