//! Maps parsed Mach-O images into guest memory.
//!
//! Milestone 2: segments are mapped through `GuestMemory` with an ASLR
//! slide, file bytes are copied into the backing store, protections come
//! from `initprot`, and a guard page is reserved after the last segment.
//! The mapping is a host-side model; it does not `mmap` real guest memory
//! and does not execute guest code.

pub mod round2;
pub mod round3;
pub mod round4;
pub mod round5;
pub mod round6;
pub mod round7;
pub mod round8;
pub mod round9;
pub mod round10;
pub mod round11;
pub mod round12;
pub mod round13;
pub mod round14;
pub mod round15;
pub mod tlv;

pub use tlv::{
    decode_descriptor, encode_descriptor, install_tlv, plan_tlv, TlvDescriptorPlan,
    TlvImagePlan, TlvKeyAllocator, TLV_DESCRIPTOR_SIZE,
};

pub use round2::{ExportResolver, FixupApplier, SegmentValidator};
pub use round3::{
    load_order, ExportGraph, GraphResolution, ImageExports, ImageNode, LoadPlan, ResolvedExport,
    TrieSource,
};
pub use round4::{
    apply_chain_plan4, assess_load4, mappable_segments4, parse_chained_imports4, plan_chain4,
    require_loadable4, resolve_import4, ChainPlan4, ChainedImport4, ImportResolution4,
    LoadGateReport4, LoadRefusal4, LookupVia4, PlannedFixup4, PlannedKind4,
    BIND_SPECIAL_DYLIB_FLAT_LOOKUP, BIND_SPECIAL_DYLIB_MAIN_EXECUTABLE, BIND_SPECIAL_DYLIB_SELF,
    BIND_SPECIAL_DYLIB_WEAK_LOOKUP,
};

use guest_memory::{GuestAddr, GuestMemory, MemoryError, RealMapping, GUEST_PAGE_SIZE, PAGE_SIZE};
use macho_parser::{FileType, MachOImage};
use std::fmt;

#[derive(Debug)]
pub enum LoaderError {
    Memory(MemoryError),
    InvalidSlide(u64),
    UnsupportedFileType(u32),
    MissingTextSegment,
    MissingEntry,
    InvalidEntryOffset(u64),
    /// The named images depend on each other in a cycle and
    /// cannot be ordered for loading.
    DependencyCycle(Vec<String>),
    /// Symbol-table or deployment metadata that does not
    /// validate against the image bytes.
    InvalidMetadata(String),
    NotImplemented(&'static str),
}

impl fmt::Display for LoaderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Memory(e) => write!(f, "guest memory error: {e}"),
            Self::InvalidSlide(s) => write!(f, "ASLR slide 0x{s:x} is not page aligned"),
            Self::UnsupportedFileType(t) => {
                write!(f, "unsupported Mach-O file type 0x{t:x} for loading")
            }
            Self::MissingTextSegment => write!(f, "image has no __TEXT segment"),
            Self::MissingEntry => write!(f, "executable has no LC_MAIN entry point"),
            Self::InvalidEntryOffset(o) => {
                write!(f, "entry offset 0x{o:x} is outside the __TEXT segment")
            }
            Self::DependencyCycle(names) => {
                write!(f, "dependency cycle among: {}", names.join(", "))
            }
            Self::InvalidMetadata(m) => write!(f, "invalid image metadata: {m}"),
            Self::NotImplemented(m) => write!(f, "not implemented: {m}"),
        }
    }
}

impl std::error::Error for LoaderError {}

impl From<MemoryError> for LoaderError {
    fn from(e: MemoryError) -> Self {
        Self::Memory(e)
    }
}

#[derive(Debug, Clone)]
pub struct MappedSegment {
    pub name: String,
    pub addr: GuestAddr,
    pub size: u64,
    pub prot: u32,
}

#[derive(Debug, Clone)]
pub struct LoadedImage {
    pub base: GuestAddr,
    pub slide: u64,
    pub entry: GuestAddr,
    pub segments: Vec<MappedSegment>,
    pub guard_pages: Vec<GuestAddr>,
}

/// One segment materialized into real host memory. `host_ptr` points
/// into a `RealMapping` owned by the `RealImage`; the pointer is only
/// valid while the `RealImage` is alive.
#[derive(Debug)]
pub struct RealSegment {
    pub name: String,
    pub guest_addr: u64,
    pub host_ptr: *mut u8,
    pub len: usize,
    pub prot: u32,
}

/// A mapped image copied into real host memory, ready for the native
/// executor. Each segment is one `RealMapping` (RW, copy, then its
/// final protections, never RWX). `entry_host` is the host address of
/// the guest entry point.
pub struct RealImage {
    pub segments: Vec<RealSegment>,
    pub entry_host: *mut u8,
    mappings: Vec<RealMapping>,
}

impl RealImage {
    /// The real mappings that own the segment memory. The segments
    /// point into these; dropping a `RealImage` unmaps them.
    pub fn mappings(&self) -> &[RealMapping] {
        &self.mappings
    }

    /// Host address of a guest address inside a materialized segment.
    pub fn host_addr(&self, guest_addr: u64) -> Option<*mut u8> {
        for seg in &self.segments {
            if guest_addr >= seg.guest_addr
                && guest_addr < seg.guest_addr.saturating_add(seg.len as u64)
            {
                let off = (guest_addr - seg.guest_addr) as usize;
                return Some(unsafe { seg.host_ptr.add(off) });
            }
        }
        None
    }
}

/// Copy a `LoadedImage` out of the modelled `GuestMemory` backing store
/// into real host memory. Segment bytes come from the model, so the
/// mapping the loader validated is the mapping that executes.
pub fn materialize(
    loaded: &LoadedImage,
    memory: &GuestMemory,
) -> Result<RealImage, LoaderError> {
    let mut segments = Vec::with_capacity(loaded.segments.len());
    let mut mappings = Vec::with_capacity(loaded.segments.len());
    for seg in &loaded.segments {
        let bytes = memory.read_bytes(seg.addr.0, seg.size as usize)?;
        let mapping = RealMapping::new_with_prot(&bytes, seg.prot)?;
        let host_ptr = mapping.as_ptr();
        segments.push(RealSegment {
            name: seg.name.clone(),
            guest_addr: seg.addr.0,
            host_ptr,
            len: seg.size as usize,
            prot: seg.prot,
        });
        mappings.push(mapping);
    }
    let entry_host = {
        let mut found = None;
        for seg in &segments {
            if loaded.entry.0 >= seg.guest_addr
                && loaded.entry.0 < seg.guest_addr.saturating_add(seg.len as u64)
            {
                let off = (loaded.entry.0 - seg.guest_addr) as usize;
                found = Some(unsafe { seg.host_ptr.add(off) });
                break;
            }
        }
        found.ok_or(LoaderError::InvalidEntryOffset(
            loaded.entry.0.saturating_sub(loaded.base.0),
        ))?
    };
    Ok(RealImage {
        segments,
        entry_host,
        mappings,
    })
}

/// Copy a `LoadedImage` into real host memory at its guest
/// addresses (`seg.addr`, slide included). Guest code that reads
/// its own segments by guest address only works when the segments
/// live at those addresses, so this uses `MAP_FIXED_NOREPLACE`
/// and fails if any guest address is already mapped. Two images
/// with the same preferred base need different slides.
pub fn materialize_fixed(
    loaded: &LoadedImage,
    memory: &GuestMemory,
) -> Result<RealImage, LoaderError> {
    let mut segments = Vec::with_capacity(loaded.segments.len());
    let mut mappings = Vec::with_capacity(loaded.segments.len());
    for seg in &loaded.segments {
        let bytes = memory.read_bytes(seg.addr.0, seg.size as usize)?;
        let mapping = RealMapping::new_fixed(&bytes, seg.addr.0, seg.prot)?;
        let host_ptr = mapping.as_ptr();
        segments.push(RealSegment {
            name: seg.name.clone(),
            guest_addr: seg.addr.0,
            host_ptr,
            len: seg.size as usize,
            prot: seg.prot,
        });
        mappings.push(mapping);
    }
    let entry_host = {
        let mut found = None;
        for seg in &segments {
            if loaded.entry.0 >= seg.guest_addr
                && loaded.entry.0 < seg.guest_addr.saturating_add(seg.len as u64)
            {
                let off = (loaded.entry.0 - seg.guest_addr) as usize;
                found = Some(unsafe { seg.host_ptr.add(off) });
                break;
            }
        }
        found.ok_or(LoaderError::InvalidEntryOffset(
            loaded.entry.0.saturating_sub(loaded.base.0),
        ))?
    };
    Ok(RealImage {
        segments,
        entry_host,
        mappings,
    })
}

/// Entry address for an image at a given slide.
///
/// `LC_MAIN` `entryoff` is defined as an offset from the start of the
/// `__TEXT` segment. That is the interpretation used here and in the
/// synthetic fixtures.
pub fn entry_address(image: &MachOImage, slide: u64) -> Result<u64, LoaderError> {
    let text = image
        .segments
        .iter()
        .find(|s| s.name == "__TEXT")
        .ok_or(LoaderError::MissingTextSegment)?;
    let off = image.entry_offset.ok_or(LoaderError::MissingEntry)?;
    if off >= text.vmsize {
        return Err(LoaderError::InvalidEntryOffset(off));
    }
    let base = text.vmaddr.checked_add(slide).ok_or(LoaderError::InvalidEntryOffset(off))?;
    base.checked_add(off)
        .ok_or(LoaderError::InvalidEntryOffset(off))
}

pub trait ImageLoader {
    fn map_image(
        &mut self,
        image: &MachOImage,
        file: &[u8],
    ) -> Result<LoadedImage, LoaderError>;
}

pub struct MachOLoader {
    pub memory: GuestMemory,
    pub slide: u64,
}

impl MachOLoader {
    pub fn new() -> Self {
        Self {
            memory: GuestMemory::new(),
            slide: 0,
        }
    }

    pub fn with_slide(slide: u64) -> Result<Self, LoaderError> {
        // Slide alignment is guest dyld semantics: a slide is
        // a multiple of the guest page size (16384), whatever
        // the host granule is. Host rounding is a separate
        // concern, owned by RealMapping's host granule.
        if slide % GUEST_PAGE_SIZE != 0 {
            return Err(LoaderError::InvalidSlide(slide));
        }
        Ok(Self {
            memory: GuestMemory::new(),
            slide,
        })
    }
}

impl Default for MachOLoader {
    fn default() -> Self {
        Self::new()
    }
}

impl ImageLoader for MachOLoader {
    fn map_image(
        &mut self,
        image: &MachOImage,
        file: &[u8],
    ) -> Result<LoadedImage, LoaderError> {
        if self.slide % GUEST_PAGE_SIZE != 0 {
            return Err(LoaderError::InvalidSlide(self.slide));
        }
        let file_type_raw = match image.file_type {
            FileType::Execute => macho_parser::MH_EXECUTE,
            FileType::Dylib => macho_parser::MH_DYLIB,
            FileType::Object => macho_parser::MH_OBJECT,
            FileType::Bundle => macho_parser::MH_BUNDLE,
            FileType::Unknown(v) => v,
        };
        match image.file_type {
            FileType::Execute | FileType::Dylib => {}
            _ => return Err(LoaderError::UnsupportedFileType(file_type_raw)),
        }
        if image.segments.is_empty() {
            return Err(LoaderError::MissingTextSegment);
        }

        let mut mapped_segments = Vec::with_capacity(image.segments.len());
        let mut base: Option<u64> = None;
        let mut end: u64 = 0;
        for segment in &image.segments {
            // Real executables start with __PAGEZERO: no file bytes
            // and no permissions, 4 GiB of address space reserved so
            // a null dereference faults. dyld does not map it, and
            // mapping it here would allocate 4 GiB of backing store.
            // Skip any segment with no file bytes and no permissions;
            // a bss-only segment still has permissions and is mapped.
            if segment.filesize == 0 && segment.initprot == 0 {
                continue;
            }
            let addr = self.memory.map_segment_at(segment, self.slide, file)?;
            if base.map_or(true, |b| addr.0 < b) {
                base = Some(addr.0);
            }
            end = end.max(addr.0.saturating_add(segment.vmsize));
            mapped_segments.push(MappedSegment {
                name: segment.name.clone(),
                addr,
                size: segment.vmsize,
                prot: segment.initprot,
            });
        }
        let base = base.ok_or(LoaderError::MissingTextSegment)?;

        // Guard page immediately after the last mapped segment.
        // The guard is a model mapping, so its address and size
        // follow the model page (PAGE_SIZE), not the guest
        // page and not the host granule.
        let mut guard_pages = Vec::new();
        let guard_addr = end.div_ceil(PAGE_SIZE) * PAGE_SIZE;
        if let Ok(guard) = self.memory.reserve_guard(guard_addr) {
            guard_pages.push(guard);
        }

        let entry = match image.file_type {
            FileType::Execute => GuestAddr(entry_address(image, self.slide)?),
            _ => GuestAddr(base),
        };
        if !self.memory.is_mapped(entry.0, 1) {
            return Err(LoaderError::InvalidEntryOffset(
                entry.0.saturating_sub(base),
            ));
        }

        Ok(LoadedImage {
            base: GuestAddr(base),
            slide: self.slide,
            entry,
            segments: mapped_segments,
            guard_pages,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use macho_parser::{Parser, MachOParser, LC_MAIN, LC_SEGMENT_64, MH_EXECUTE, MH_MAGIC_64, CPU_SUBTYPE_ARM64_ALL, CPU_TYPE_ARM64};

    fn push_u32(buf: &mut Vec<u8>, v: u32) {
        buf.extend_from_slice(&v.to_le_bytes());
    }

    fn push_u64(buf: &mut Vec<u8>, v: u64) {
        buf.extend_from_slice(&v.to_le_bytes());
    }

    fn push_fixed(buf: &mut Vec<u8>, s: &str, n: usize) {
        let mut field = vec![0u8; n];
        field[..s.len()].copy_from_slice(s.as_bytes());
        buf.extend_from_slice(&field);
    }

    /// Minimal MH_EXECUTE arm64 fixture. __TEXT at 0x100000000, __text at
    /// file offset 208 holds `mov x0, #42; ret` (8 bytes). LC_MAIN
    /// entryoff is 208, an offset from the start of __TEXT.
    /// This builder mirrors tools/gen-fixture.py byte for byte.
    pub fn synthetic_exec_fixture() -> Vec<u8> {
        let code: [u8; 8] = [0x40, 0x05, 0x80, 0xd2, 0xc0, 0x03, 0x5f, 0xd6];
        let code_off: u64 = 208;
        let mut segment_cmd: Vec<u8> = Vec::new();
        push_u32(&mut segment_cmd, LC_SEGMENT_64);
        push_u32(&mut segment_cmd, 72 + 80);
        push_fixed(&mut segment_cmd, "__TEXT", 16);
        push_u64(&mut segment_cmd, 0x1000_0000_0);
        push_u64(&mut segment_cmd, 0x4000);
        push_u64(&mut segment_cmd, 0);
        push_u64(&mut segment_cmd, code_off + code.len() as u64);
        push_u32(&mut segment_cmd, 7);
        push_u32(&mut segment_cmd, 5);
        push_u32(&mut segment_cmd, 1);
        push_u32(&mut segment_cmd, 0);
        push_fixed(&mut segment_cmd, "__text", 16);
        push_fixed(&mut segment_cmd, "__TEXT", 16);
        push_u64(&mut segment_cmd, 0x1000_0000_0 + code_off);
        push_u64(&mut segment_cmd, code.len() as u64);
        push_u32(&mut segment_cmd, code_off as u32);
        push_u32(&mut segment_cmd, 2);
        push_u32(&mut segment_cmd, 0);
        push_u32(&mut segment_cmd, 0);
        push_u32(&mut segment_cmd, 0x8000_0400);
        push_u32(&mut segment_cmd, 0);
        push_u32(&mut segment_cmd, 0);
        push_u32(&mut segment_cmd, 0);

        let mut main_cmd: Vec<u8> = Vec::new();
        push_u32(&mut main_cmd, LC_MAIN);
        push_u32(&mut main_cmd, 24);
        push_u64(&mut main_cmd, code_off);
        push_u64(&mut main_cmd, 0);

        let sizeofcmds = (segment_cmd.len() + main_cmd.len()) as u32;
        let mut buf: Vec<u8> = Vec::new();
        push_u32(&mut buf, MH_MAGIC_64);
        push_u32(&mut buf, CPU_TYPE_ARM64);
        push_u32(&mut buf, CPU_SUBTYPE_ARM64_ALL);
        push_u32(&mut buf, MH_EXECUTE);
        push_u32(&mut buf, 2);
        push_u32(&mut buf, sizeofcmds);
        push_u32(&mut buf, 0);
        push_u32(&mut buf, 0);
        buf.extend_from_slice(&segment_cmd);
        buf.extend_from_slice(&main_cmd);
        debug_assert_eq!(buf.len() as u64, code_off);
        buf.extend_from_slice(&code);
        buf
    }

    #[test]
    fn maps_exec_fixture_with_slide_and_entry() {
        let file = synthetic_exec_fixture();
        let image = Parser::parse(&file).expect("fixture should parse");
        assert_eq!(image.entry_offset, Some(208));
        let mut loader = MachOLoader::with_slide(0x4000).unwrap();
        let loaded = loader.map_image(&image, &file).expect("fixture should map");
        assert_eq!(loaded.base.0, 0x1_0000_4000);
        assert_eq!(loaded.slide, 0x4000);
        assert_eq!(loaded.entry.0, 0x1_0000_4000 + 208);
        assert_eq!(loaded.segments.len(), 1);
        assert_eq!(loaded.segments[0].prot, 5);
        assert_eq!(loaded.guard_pages.len(), 1);
        let code = loader.memory.read_bytes(loaded.entry.0, 8).unwrap();
        assert_eq!(code, vec![0x40, 0x05, 0x80, 0xd2, 0xc0, 0x03, 0x5f, 0xd6]);
        // First byte of the code is `mov x0, #42`: the immediate 42 is
        // encoded in the instruction, verified byte for byte above.
        assert_eq!(code[0], 0x40);
    }

    #[test]
    fn rejects_unaligned_slide() {
        assert!(matches!(
            MachOLoader::with_slide(0x100),
            Err(LoaderError::InvalidSlide(_))
        ));
        // 4096-aligned is not enough: slides follow the guest
        // page size (16384), independent of the host granule.
        assert!(matches!(
            MachOLoader::with_slide(0x2000),
            Err(LoaderError::InvalidSlide(_))
        ));
        assert!(MachOLoader::with_slide(0x4000).is_ok());
    }

    #[test]
    fn rejects_writable_executable_segment() {
        let mut file = synthetic_exec_fixture();
        // initprot offset in the segment command: header 32, cmd 8,
        // name 16, vmaddr/vmsize/fileoff/filesize 32, maxprot 4.
        let initprot_off = 32 + 8 + 16 + 32 + 4;
        file[initprot_off..initprot_off + 4].copy_from_slice(&7u32.to_le_bytes());
        let image = Parser::parse(&file).expect("fixture should parse");
        let mut loader = MachOLoader::new();
        assert!(matches!(
            loader.map_image(&image, &file),
            Err(LoaderError::Memory(MemoryError::WritableExecutable { .. }))
        ));
    }

    #[test]
    fn rejects_missing_entry_on_execute() {
        let file = synthetic_exec_fixture();
        let mut image = Parser::parse(&file).expect("fixture should parse");
        image.entry_offset = None;
        let mut loader = MachOLoader::new();
        assert!(matches!(
            loader.map_image(&image, &file),
            Err(LoaderError::MissingEntry)
        ));
    }

    /// A real Mach-O built with the NDK clang targeting
    /// arm64-apple-ios and linked by ld64.lld (see
    /// tools/real-macho/gen-real-macho.sh). It carries __PAGEZERO,
    /// __TEXT, __LINKEDIT, LC_BUILD_VERSION (platform ios, minos
    /// 15.0, sdk 18.0) and LC_MAIN. Parsing and mapping it proves
    /// the loader handles a compiler-produced file, not only the
    /// hand-built fixtures.
    #[test]
    fn maps_real_clang_macho() {
        let file = include_bytes!("../../../tests/fixtures/real-arm64-macho");
        let image = Parser::parse(file).expect("real Mach-O parses");
        assert_eq!(image.build_platform, Some(2)); // PLATFORM_IOS
        assert_eq!(image.entry_offset, Some(0x4000));
        // __PAGEZERO is present in the file but skipped at map time.
        assert!(image.segments.iter().any(|s| s.name == "__PAGEZERO"));
        let mut loader = MachOLoader::new();
        let loaded = loader.map_image(&image, file).expect("real Mach-O maps");
        assert_eq!(loaded.entry.0, 0x1_0000_4000);
        assert_eq!(loaded.segments.len(), 2); // __TEXT, __LINKEDIT
        assert_eq!(loaded.segments[0].name, "__TEXT");
        assert_eq!(loaded.segments[0].prot, 5); // r-x
        let code = loader.memory.read_bytes(loaded.entry.0, 8).unwrap();
        assert_eq!(code, [0x40, 0x05, 0x80, 0xd2, 0xc0, 0x03, 0x5f, 0xd6]);
    }

    #[test]
    fn rejects_segment_data_outside_file() {
        let file = synthetic_exec_fixture();
        let image = Parser::parse(&file).expect("fixture should parse");
        let short = &file[..100];
        let mut loader = MachOLoader::new();
        assert!(loader.map_image(&image, short).is_err());
    }
}
