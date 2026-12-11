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
//! reports.

use std::collections::HashMap;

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
/// metal-compat's `BiplanarFormat` names.
pub const IOSURFACE_FORMAT_BGRA: u32 = iosurface_fourcc(*b"BGRA");
pub const IOSURFACE_FORMAT_RGBA: u32 = iosurface_fourcc(*b"RGBA");
pub const IOSURFACE_FORMAT_420V: u32 = iosurface_fourcc(*b"420v");
pub const IOSURFACE_FORMAT_X420: u32 = iosurface_fourcc(*b"x420");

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
}
