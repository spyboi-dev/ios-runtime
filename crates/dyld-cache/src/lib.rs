//! dyld shared cache parser.
//!
//! Milestone 20. Real iOS apps link against the dyld shared cache,
//! not loose dylibs, so the runtime has to read the cache to find
//! where an image lives and what it exports. The layout follows
//! Apple's `dyld_cache_format.h` (dyld source):
//!
//! * `dyld_cache_header`: magic `dyld_v1  arm64` (16 bytes), then
//!   mapping/image offsets and counts, `dyldBaseAddress`, code
//!   signature, slide info, local symbols, uuid, cache type,
//!   branch pools, accelerate info, image text info, patch info,
//!   program closures, platform, format version. The v1 header is
//!   232 bytes through `formatVersion`; the fields after it
//!   (`dylibsExpectedOnDisk` through `symbolFileUUID`, then the
//!   subcache array offset/count) are parsed when the file is long
//!   enough to hold them.
//! * `dyld_cache_mapping_info` (32 bytes): address, size,
//!   fileOffset, maxProt, initProt.
//! * `dyld_cache_image_info` (32 bytes): address, modTime, inode,
//!   pathFileOffset, pad.
//! * `dyld_cache_image_text_info` (32 bytes): uuid, loadAddress,
//!   textSegmentSize, pathFileOffset.
//! * `dyld_cache_local_symbols_info` (24 bytes): nlistOffset,
//!   nlistCount, stringsOffset, stringsSize, entriesOffset,
//!   entriesCount. Each `dyld_cache_local_symbols_entry` (12
//!   bytes) is a dylib file offset plus an nlist range, and each
//!   `nlist_64` (16 bytes) is n_strx, n_type, n_sect, n_desc,
//!   n_value. A symbol's runtime address is its n_value plus the
//!   image slide (cache address minus preferred `__TEXT` vmaddr).
//! * `dyld_subcache_entry` (32 bytes): uuid, cacheVMOffset,
//!   fileOffset. In a multi-cache the subcache is a separate
//!   file; the entry records where its images sit relative to the
//!   main cache base (the lowest mapping address).
//!
//! Every read is bounds-checked against the supplied bytes.
//! Nothing here trusts a length or offset from the file. The
//! synthetic cache the tests build is assembled from the runtime's
//! own dylib fixtures, not copied from a real Apple cache.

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

use dyld_compat::{lookup_export, DyldError};
use macho_parser::{MachOError, MachOImage, MachOParser, Parser};
use std::fmt;

/// Cache magic for an arm64 cache: the 14-byte string
/// `dyld_v1  arm64` NUL-padded to the 16-byte magic field.
pub const CACHE_MAGIC_ARM64: &[u8; 16] = b"dyld_v1  arm64\0\0";

/// Size of the v1 header through `formatVersion`.
pub const HEADER_V1_SIZE: usize = 232;
/// Size of the header through `symbolFileUUID`.
pub const HEADER_V1_EXT_SIZE: usize = 292;
/// Size of the full header through `dynamicDataMaxSize`.
pub const HEADER_SIZE: usize = 348;

/// `dyld_cache_mapping_info` size.
pub const MAPPING_INFO_SIZE: usize = 32;
/// `dyld_cache_image_info` size.
pub const IMAGE_INFO_SIZE: usize = 32;
/// `dyld_cache_image_text_info` size.
pub const IMAGE_TEXT_INFO_SIZE: usize = 32;
/// `dyld_cache_local_symbols_info` size.
pub const LOCAL_SYMBOLS_INFO_SIZE: usize = 24;
/// `dyld_cache_local_symbols_entry` size.
pub const LOCAL_SYMBOLS_ENTRY_SIZE: usize = 12;
/// `nlist_64` size.
pub const NLIST_64_SIZE: usize = 16;
/// `dyld_subcache_entry` size.
pub const SUBCACHE_ENTRY_SIZE: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CacheError {
    BadMagic,
    Truncated { field: &'static str, offset: usize },
    InvalidHeader(String),
    ImageNotFound(String),
    SymbolNotFound(String),
    MachO(String),
    Trie(String),
}

impl fmt::Display for CacheError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadMagic => write!(f, "not a dyld shared cache (bad magic)"),
            Self::Truncated { field, offset } => {
                write!(f, "{field} is truncated at offset {offset}")
            }
            Self::InvalidHeader(m) => write!(f, "invalid cache header: {m}"),
            Self::ImageNotFound(p) => write!(f, "image not in cache: {p}"),
            Self::SymbolNotFound(s) => write!(f, "symbol not in cache: {s}"),
            Self::MachO(m) => write!(f, "Mach-O parse failed: {m}"),
            Self::Trie(m) => write!(f, "export trie lookup failed: {m}"),
        }
    }
}

impl std::error::Error for CacheError {}

impl From<MachOError> for CacheError {
    fn from(e: MachOError) -> Self {
        Self::MachO(e.to_string())
    }
}

impl From<DyldError> for CacheError {
    fn from(e: DyldError) -> Self {
        Self::Trie(e.to_string())
    }
}

fn read_u32(data: &[u8], offset: usize, field: &'static str) -> Result<u32, CacheError> {
    let bytes = data.get(offset..offset + 4).ok_or(CacheError::Truncated {
        field,
        offset,
    })?;
    Ok(u32::from_le_bytes(bytes.try_into().unwrap()))
}

fn read_u64(data: &[u8], offset: usize, field: &'static str) -> Result<u64, CacheError> {
    let bytes = data.get(offset..offset + 8).ok_or(CacheError::Truncated {
        field,
        offset,
    })?;
    Ok(u64::from_le_bytes(bytes.try_into().unwrap()))
}

fn read_cstr(data: &[u8], start: usize) -> Result<String, CacheError> {
    let slice = data.get(start..).ok_or(CacheError::Truncated {
        field: "string",
        offset: start,
    })?;
    let end = slice.iter().position(|b| *b == 0).ok_or(CacheError::Truncated {
        field: "unterminated string",
        offset: start,
    })?;
    std::str::from_utf8(&slice[..end])
        .map(|s| s.to_string())
        .map_err(|_| CacheError::Truncated {
            field: "non-UTF8 string",
            offset: start,
        })
}

/// The parsed cache header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheHeader {
    pub magic: [u8; 16],
    pub mapping_offset: u32,
    pub mapping_count: u32,
    pub images_offset: u32,
    pub images_count: u32,
    pub dyld_base_address: u64,
    pub code_signature_offset: u64,
    pub code_signature_size: u64,
    pub slide_info_offset: u64,
    pub slide_info_size: u64,
    pub local_symbols_offset: u64,
    pub local_symbols_size: u64,
    pub uuid: [u8; 16],
    pub cache_type: u64,
    pub branch_pools_offset: u32,
    pub branch_pools_count: u32,
    pub accelerate_info_addr: u64,
    pub accelerate_info_size: u64,
    pub images_text_offset: u64,
    pub images_text_count: u64,
    pub patch_info_addr: u64,
    pub patch_info_size: u64,
    pub prog_closures_addr: u64,
    pub prog_closures_size: u64,
    pub prog_closures_trie_addr: u64,
    pub prog_closures_trie_size: u64,
    pub platform: u32,
    pub format_version: u32,
    /// Present when the file holds at least 292 header bytes.
    pub dylibs_expected_on_disk: Option<u64>,
    pub simulator: Option<u64>,
    pub dyld_in_cache_mh: Option<u64>,
    pub dyld_in_cache_entry: Option<u64>,
    pub cache_sub_type: Option<u32>,
    pub symbol_file_uuid: Option<[u8; 16]>,
    /// Present when the file holds the full 348-byte header.
    pub sub_cache_array_offset: Option<u64>,
    pub sub_cache_array_count: Option<u32>,
}

impl CacheHeader {
    pub fn parse(data: &[u8]) -> Result<Self, CacheError> {
        if data.len() < HEADER_V1_SIZE {
            return Err(CacheError::Truncated {
                field: "cache header",
                offset: data.len(),
            });
        }
        let mut magic = [0u8; 16];
        magic.copy_from_slice(&data[0..16]);
        if &magic != CACHE_MAGIC_ARM64 {
            return Err(CacheError::BadMagic);
        }
        let mut uuid = [0u8; 16];
        uuid.copy_from_slice(&data[88..104]);
        let mut header = Self {
            magic,
            mapping_offset: read_u32(data, 16, "mappingOffset")?,
            mapping_count: read_u32(data, 20, "mappingCount")?,
            images_offset: read_u32(data, 24, "imagesOffset")?,
            images_count: read_u32(data, 28, "imagesCount")?,
            dyld_base_address: read_u64(data, 32, "dyldBaseAddress")?,
            code_signature_offset: read_u64(data, 40, "codeSignatureOffset")?,
            code_signature_size: read_u64(data, 48, "codeSignatureSize")?,
            slide_info_offset: read_u64(data, 56, "slideInfoOffset")?,
            slide_info_size: read_u64(data, 64, "slideInfoSize")?,
            local_symbols_offset: read_u64(data, 72, "localSymbolsOffset")?,
            local_symbols_size: read_u64(data, 80, "localSymbolsSize")?,
            uuid,
            cache_type: read_u64(data, 104, "cacheType")?,
            branch_pools_offset: read_u32(data, 112, "branchPoolsOffset")?,
            branch_pools_count: read_u32(data, 116, "branchPoolsCount")?,
            accelerate_info_addr: read_u64(data, 120, "accelerateInfoAddr")?,
            accelerate_info_size: read_u64(data, 128, "accelerateInfoSize")?,
            images_text_offset: read_u64(data, 136, "imagesTextOffset")?,
            images_text_count: read_u64(data, 144, "imagesTextCount")?,
            patch_info_addr: read_u64(data, 152, "patchInfoAddr")?,
            patch_info_size: read_u64(data, 160, "patchInfoSize")?,
            prog_closures_addr: read_u64(data, 176, "progClosuresAddr")?,
            prog_closures_size: read_u64(data, 184, "progClosuresSize")?,
            prog_closures_trie_addr: read_u64(data, 192, "progClosuresTrieAddr")?,
            prog_closures_trie_size: read_u64(data, 200, "progClosuresTrieSize")?,
            platform: read_u32(data, 208, "platform")?,
            format_version: read_u32(data, 212, "formatVersion")?,
            dylibs_expected_on_disk: None,
            simulator: None,
            dyld_in_cache_mh: None,
            dyld_in_cache_entry: None,
            cache_sub_type: None,
            symbol_file_uuid: None,
            sub_cache_array_offset: None,
            sub_cache_array_count: None,
        };
        if data.len() >= HEADER_V1_EXT_SIZE {
            header.dylibs_expected_on_disk = Some(read_u64(data, 216, "dylibsExpectedOnDisk")?);
            header.simulator = Some(read_u64(data, 224, "simulator")?);
            header.dyld_in_cache_mh = Some(read_u64(data, 232, "dyldInCacheMH")?);
            header.dyld_in_cache_entry = Some(read_u64(data, 240, "dyldInCacheEntry")?);
            header.cache_sub_type = Some(read_u32(data, 256, "cacheSubType")?);
            let mut symbol_uuid = [0u8; 16];
            symbol_uuid.copy_from_slice(&data[260..276]);
            header.symbol_file_uuid = Some(symbol_uuid);
        }
        if data.len() >= HEADER_SIZE {
            header.sub_cache_array_offset = Some(read_u64(data, 276, "subCacheArrayOffset")?);
            header.sub_cache_array_count = Some(read_u32(data, 284, "subCacheArrayCount")?);
        }
        if header.mapping_count > 1_000_000 || header.images_count > 1_000_000 {
            return Err(CacheError::InvalidHeader(
                "mapping or image count is oversized".to_string(),
            ));
        }
        Ok(header)
    }
}

/// One `dyld_cache_mapping_info`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CacheMapping {
    pub address: u64,
    pub size: u64,
    pub file_offset: u64,
    pub max_prot: u32,
    pub init_prot: u32,
}

/// One `dyld_cache_image_info`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheImage {
    pub address: u64,
    pub mod_time: u64,
    pub inode: u64,
    pub path: String,
}

/// One `dyld_cache_image_text_info`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheImageText {
    pub uuid: [u8; 16],
    pub load_address: u64,
    pub text_segment_size: u32,
    pub path: String,
}

/// One `dyld_cache_local_symbols_entry`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalSymbolsEntry {
    pub dylib_offset: u32,
    pub nlist_start_index: u32,
    pub nlist_count: u32,
}

/// One `nlist_64`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Nlist64 {
    pub strx: u32,
    pub n_type: u8,
    pub n_sect: u8,
    pub n_desc: u16,
    pub n_value: u64,
}

/// One `dyld_subcache_entry`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubcacheEntry {
    pub uuid: [u8; 16],
    pub cache_vm_offset: u64,
    pub file_offset: u64,
}

/// One resolved symbol: the image it lives in and its unslid
/// address (the nlist `n_value`). The runtime address is
/// `address + slide`, where the slide is the image's cache
/// address minus its preferred `__TEXT` vmaddr.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheSymbol {
    pub image_index: usize,
    pub image_path: String,
    pub address: u64,
}

/// A parsed dyld shared cache. Borrows the cache file bytes; the
/// parsed tables are owned.
pub struct DyldCache<'a> {
    bytes: &'a [u8],
    pub header: CacheHeader,
    pub mappings: Vec<CacheMapping>,
    pub images: Vec<CacheImage>,
    pub image_texts: Vec<CacheImageText>,
    pub subcaches: Vec<SubcacheEntry>,
    local_symbols_base: u64,
    nlist_offset: u32,
    nlist_count: u32,
    strings_offset: u32,
    strings_size: u32,
    entries: Vec<LocalSymbolsEntry>,
}

impl<'a> DyldCache<'a> {
    /// Parse the cache header and tables out of `bytes`.
    pub fn parse(bytes: &'a [u8]) -> Result<Self, CacheError> {
        let header = CacheHeader::parse(bytes)?;
        let mut mappings = Vec::with_capacity(header.mapping_count as usize);
        for i in 0..header.mapping_count as usize {
            let off = header.mapping_offset as usize + i * MAPPING_INFO_SIZE;
            mappings.push(CacheMapping {
                address: read_u64(bytes, off, "mapping address")?,
                size: read_u64(bytes, off + 8, "mapping size")?,
                file_offset: read_u64(bytes, off + 16, "mapping fileOffset")?,
                max_prot: read_u32(bytes, off + 24, "mapping maxProt")?,
                init_prot: read_u32(bytes, off + 28, "mapping initProt")?,
            });
        }
        let mut images = Vec::with_capacity(header.images_count as usize);
        for i in 0..header.images_count as usize {
            let off = header.images_offset as usize + i * IMAGE_INFO_SIZE;
            let address = read_u64(bytes, off, "image address")?;
            let mod_time = read_u64(bytes, off + 8, "image modTime")?;
            let inode = read_u64(bytes, off + 16, "image inode")?;
            let path_off = read_u32(bytes, off + 24, "image pathFileOffset")? as usize;
            let path = read_cstr(bytes, path_off)?;
            images.push(CacheImage {
                address,
                mod_time,
                inode,
                path,
            });
        }
        let mut image_texts = Vec::with_capacity(header.images_text_count as usize);
        for i in 0..header.images_text_count as usize {
            let off = header.images_text_offset as usize + i * IMAGE_TEXT_INFO_SIZE;
            let mut uuid = [0u8; 16];
            let uuid_bytes = bytes.get(off..off + 16).ok_or(CacheError::Truncated {
                field: "image text uuid",
                offset: off,
            })?;
            uuid.copy_from_slice(uuid_bytes);
            let load_address = read_u64(bytes, off + 16, "image text loadAddress")?;
            let text_segment_size =
                read_u32(bytes, off + 24, "image text textSegmentSize")?;
            let path_off = read_u32(bytes, off + 28, "image text pathFileOffset")? as usize;
            let path = read_cstr(bytes, path_off)?;
            image_texts.push(CacheImageText {
                uuid,
                load_address,
                text_segment_size,
                path,
            });
        }
        let mut subcaches = Vec::new();
        if let (Some(off), Some(count)) = (
            header.sub_cache_array_offset,
            header.sub_cache_array_count,
        ) {
            if count > 1_000_000 {
                return Err(CacheError::InvalidHeader(
                    "subcache count is oversized".to_string(),
                ));
            }
            for i in 0..count as usize {
                let base = off as usize + i * SUBCACHE_ENTRY_SIZE;
                let mut uuid = [0u8; 16];
                let uuid_bytes = bytes.get(base..base + 16).ok_or(CacheError::Truncated {
                    field: "subcache uuid",
                    offset: base,
                })?;
                uuid.copy_from_slice(uuid_bytes);
                subcaches.push(SubcacheEntry {
                    uuid,
                    cache_vm_offset: read_u64(bytes, base + 16, "subcache cacheVMOffset")?,
                    file_offset: read_u64(bytes, base + 24, "subcache fileOffset")?,
                });
            }
        }
        // Local symbols: the info block sits at
        // localSymbolsOffset; its fields are offsets relative to
        // that base.
        let (mut nlist_offset, mut nlist_count, mut strings_offset, mut strings_size) =
            (0u32, 0u32, 0u32, 0u32);
        let mut entries = Vec::new();
        if header.local_symbols_size >= LOCAL_SYMBOLS_INFO_SIZE as u64 {
            let base = header.local_symbols_offset as usize;
            nlist_offset = read_u32(bytes, base, "local symbols nlistOffset")?;
            nlist_count = read_u32(bytes, base + 4, "local symbols nlistCount")?;
            strings_offset = read_u32(bytes, base + 8, "local symbols stringsOffset")?;
            strings_size = read_u32(bytes, base + 12, "local symbols stringsSize")?;
            let entries_offset = read_u32(bytes, base + 16, "local symbols entriesOffset")?;
            let entries_count = read_u32(bytes, base + 20, "local symbols entriesCount")?;
            if entries_count > 1_000_000 || nlist_count > 1_000_000 {
                return Err(CacheError::InvalidHeader(
                    "local symbols count is oversized".to_string(),
                ));
            }
            for i in 0..entries_count as usize {
                let off = base + entries_offset as usize + i * LOCAL_SYMBOLS_ENTRY_SIZE;
                entries.push(LocalSymbolsEntry {
                    dylib_offset: read_u32(bytes, off, "local symbols entry dylibOffset")?,
                    nlist_start_index: read_u32(
                        bytes,
                        off + 4,
                        "local symbols entry nlistStartIndex",
                    )?,
                    nlist_count: read_u32(bytes, off + 8, "local symbols entry nlistCount")?,
                });
            }
        }
        let local_symbols_base = header.local_symbols_offset;
        Ok(Self {
            bytes,
            header,
            mappings,
            images,
            image_texts,
            subcaches,
            local_symbols_base,
            nlist_offset,
            nlist_count,
            strings_offset,
            strings_size,
            entries,
        })
    }

    /// Lowest mapping address: the cache base. Subcache VM
    /// offsets are relative to it.
    pub fn cache_base(&self) -> Option<u64> {
        self.mappings.iter().map(|m| m.address).min()
    }

    /// File offset of an image's first byte, through the mapping
    /// that contains its address.
    pub fn image_file_offset(&self, index: usize) -> Result<u64, CacheError> {
        let image = self.images.get(index).ok_or_else(|| {
            CacheError::ImageNotFound(format!("image index {index}"))
        })?;
        for mapping in &self.mappings {
            if image.address >= mapping.address
                && image.address < mapping.address.saturating_add(mapping.size)
            {
                return Ok(mapping.file_offset + (image.address - mapping.address));
            }
        }
        Err(CacheError::ImageNotFound(image.path.clone()))
    }

    /// File offset of an image, by path.
    pub fn image_file_offset_for(&self, path: &str) -> Result<u64, CacheError> {
        let index = self
            .images
            .iter()
            .position(|i| i.path == path)
            .ok_or_else(|| CacheError::ImageNotFound(path.to_string()))?;
        self.image_file_offset(index)
    }

    /// The Mach-O file bytes of an image, from its file offset to
    /// the end of its mapping. The parser only reads the header
    /// and load commands, so trailing mapping bytes are harmless.
    pub fn image_bytes(&self, path: &str) -> Result<&'a [u8], CacheError> {
        let index = self
            .images
            .iter()
            .position(|i| i.path == path)
            .ok_or_else(|| CacheError::ImageNotFound(path.to_string()))?;
        let image = &self.images[index];
        let file_off = self.image_file_offset(index)? as usize;
        let size = self
            .mappings
            .iter()
            .find(|m| {
                image.address >= m.address
                    && image.address < m.address.saturating_add(m.size)
            })
            .map(|m| {
                (m.address.saturating_add(m.size) - image.address) as usize
            })
            .unwrap_or(0);
        let end = file_off.saturating_add(size).min(self.bytes.len());
        self.bytes.get(file_off..end).ok_or(CacheError::Truncated {
            field: "image bytes",
            offset: file_off,
        })
    }

    /// Parse an image's Mach-O out of the cache, returning the
    /// parsed image and its file bytes. Feed both to
    /// `MachOLoader::map_image` with the slide from
    /// `slide_for`.
    pub fn load_image(&self, path: &str) -> Result<(MachOImage, Vec<u8>), CacheError> {
        let bytes = self.image_bytes(path)?;
        let image = Parser::parse(bytes)?;
        Ok((image, bytes.to_vec()))
    }

    /// ASLR slide for an image: cache address minus preferred
    /// `__TEXT` vmaddr, from the image's own Mach-O header.
    pub fn slide_for(&self, path: &str) -> Result<u64, CacheError> {
        let index = self
            .images
            .iter()
            .position(|i| i.path == path)
            .ok_or_else(|| CacheError::ImageNotFound(path.to_string()))?;
        let (image, _) = self.load_image(path)?;
        let text = image
            .segments
            .iter()
            .find(|s| s.name == "__TEXT")
            .ok_or_else(|| {
                CacheError::InvalidHeader(format!("image {path} has no __TEXT segment"))
            })?;
        Ok(self.images[index].address.wrapping_sub(text.vmaddr))
    }

    fn nlist_at(&self, index: u32) -> Result<Nlist64, CacheError> {
        if index >= self.nlist_count {
            return Err(CacheError::Truncated {
                field: "nlist index",
                offset: index as usize,
            });
        }
        let off = self.local_symbols_base as usize
            + self.nlist_offset as usize
            + index as usize * NLIST_64_SIZE;
        Ok(Nlist64 {
            strx: read_u32(self.bytes, off, "nlist n_strx")?,
            n_type: *self.bytes.get(off + 4).ok_or(CacheError::Truncated {
                field: "nlist n_type",
                offset: off + 4,
            })?,
            n_sect: *self.bytes.get(off + 5).ok_or(CacheError::Truncated {
                field: "nlist n_sect",
                offset: off + 5,
            })?,
            n_desc: {
                let b = self.bytes.get(off + 6..off + 8).ok_or(CacheError::Truncated {
                    field: "nlist n_desc",
                    offset: off + 6,
                })?;
                u16::from_le_bytes(b.try_into().unwrap())
            },
            n_value: read_u64(self.bytes, off + 8, "nlist n_value")?,
        })
    }

    fn nlist_name(&self, nlist: &Nlist64) -> Result<String, CacheError> {
        let off = self.local_symbols_base as usize
            + self.strings_offset as usize
            + nlist.strx as usize;
        if nlist.strx as usize >= self.strings_size as usize {
            return Err(CacheError::Truncated {
                field: "nlist string",
                offset: off,
            });
        }
        read_cstr(self.bytes, off)
    }

    /// Resolve a symbol name through the local symbols table:
    /// each entry's nlist range is scanned, and a match returns
    /// the image it lives in and its unslid address. Returns
    /// `Ok(None)` when the symbol is absent.
    pub fn resolve_symbol(&self, name: &str) -> Result<Option<CacheSymbol>, CacheError> {
        for entry in &self.entries {
            let image_index = self
                .images
                .iter()
                .position(|i| {
                    self.image_file_offset_for(&i.path)
                        .map(|off| off == entry.dylib_offset as u64)
                        .unwrap_or(false)
                });
            let Some(image_index) = image_index else {
                continue;
            };
            for n in 0..entry.nlist_count {
                let nlist = self.nlist_at(entry.nlist_start_index + n)?;
                if self.nlist_name(&nlist)? == name {
                    return Ok(Some(CacheSymbol {
                        image_index,
                        image_path: self.images[image_index].path.clone(),
                        address: nlist.n_value,
                    }));
                }
            }
        }
        Ok(None)
    }

    /// Resolve a symbol through one image's own export trie
    /// (`LC_DYLD_EXPORTS_TRIE` in its `__LINKEDIT`). Returns the
    /// preferred address, or `Ok(None)` when the image has no
    /// trie or the symbol is not exported.
    pub fn resolve_export(
        &self,
        path: &str,
        symbol: &str,
    ) -> Result<Option<u64>, CacheError> {
        let (image, bytes) = self.load_image(path)?;
        let Some(region) = &image.exports_trie else {
            return Ok(None);
        };
        // Trie offsets are relative to the image start, and the
        // bytes `load_image` returns start at the image start.
        let start = region.offset as usize;
        let end = start.saturating_add(region.size as usize);
        let trie = bytes.get(start..end).ok_or(CacheError::Truncated {
            field: "export trie",
            offset: start,
        })?;
        match lookup_export(trie, symbol)? {
            Some(export) => Ok(Some(export.address)),
            None => Ok(None),
        }
    }

    /// The subcache whose VM range holds `address`, if any. The
    /// range starts at `cache_base + cacheVMOffset` and runs to
    /// the next subcache's offset, or to the end of the cache.
    pub fn subcache_for(&self, address: u64) -> Option<&SubcacheEntry> {
        let base = self.cache_base()?;
        let mut sorted: Vec<&SubcacheEntry> = self.subcaches.iter().collect();
        sorted.sort_by_key(|s| s.cache_vm_offset);
        for (i, sub) in sorted.iter().enumerate() {
            let start = base.saturating_add(sub.cache_vm_offset);
            let end = sorted
                .get(i + 1)
                .map(|next| base.saturating_add(next.cache_vm_offset))
                .unwrap_or(u64::MAX);
            if address >= start && address < end {
                return Some(sub);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use test_fixtures::{dylib_fixture_named, TEXT_BASE};

    const IMAGE_A_PATH: &str = "@rpath/libanswer_a.dylib";
    const IMAGE_B_PATH: &str = "@rpath/libanswer_b.dylib";
    const IMAGE_B_ADDR: u64 = TEXT_BASE + 0x200_000;

    fn align_up(v: usize, align: usize) -> usize {
        v.div_ceil(align) * align
    }

    fn put_u32(buf: &mut [u8], off: usize, v: u32) {
        buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
    }

    fn put_u64(buf: &mut [u8], off: usize, v: u64) {
        buf[off..off + 8].copy_from_slice(&v.to_le_bytes());
    }

    /// Build a synthetic two-image cache from the runtime's own
    /// named dylib fixtures. Layout: 348-byte header at 0,
    /// mapping infos at 0x200, image infos at 0x240, image text
    /// infos at 0x280, local symbols at 0x2c0, subcache array at
    /// 0x400, path strings at 0x500, image A at 0x1000, image B
    /// at 0x2000. Image A sits at its preferred base (slide 0);
    /// image B sits 0x200000 higher (slide 0x200000) and is
    /// recorded in the subcache entry.
    fn build_synthetic_cache() -> (Vec<u8>, u64, u64) {
        let a = dylib_fixture_named(IMAGE_A_PATH, "_answer_a", 21);
        let b = dylib_fixture_named(IMAGE_B_PATH, "_answer_b", 42);
        let a_off = 0x1000usize;
        let b_off = 0x2000usize;
        let paths_off = 0x500usize;
        let strings_off = 0x310usize;
        let mut file = vec![0u8; b_off + align_up(b.file.len(), 0x1000)];

        // Header.
        file[0..16].copy_from_slice(CACHE_MAGIC_ARM64);
        put_u32(&mut file, 16, 0x200); // mappingOffset
        put_u32(&mut file, 20, 2); // mappingCount
        put_u32(&mut file, 24, 0x240); // imagesOffset
        put_u32(&mut file, 28, 2); // imagesCount
        put_u64(&mut file, 32, TEXT_BASE); // dyldBaseAddress
        put_u64(&mut file, 72, 0x2c0); // localSymbolsOffset
        put_u64(&mut file, 80, 0x200); // localSymbolsSize
        put_u64(&mut file, 104, 1); // cacheType: production
        put_u64(&mut file, 136, 0x280); // imagesTextOffset
        put_u64(&mut file, 144, 2); // imagesTextCount
        put_u32(&mut file, 208, 2); // platform: iOS
        put_u32(&mut file, 212, 3); // formatVersion
        put_u64(&mut file, 276, 0x400); // subCacheArrayOffset
        put_u32(&mut file, 284, 1); // subCacheArrayCount

        // Mapping infos: address, size, fileOffset, maxProt, initProt.
        let a_size = align_up(a.file.len(), 0x1000) as u64;
        let b_size = align_up(b.file.len(), 0x1000) as u64;
        put_u64(&mut file, 0x200, TEXT_BASE);
        put_u64(&mut file, 0x208, a_size);
        put_u64(&mut file, 0x210, a_off as u64);
        put_u32(&mut file, 0x218, 7);
        put_u32(&mut file, 0x21c, 5);
        put_u64(&mut file, 0x220, IMAGE_B_ADDR);
        put_u64(&mut file, 0x228, b_size);
        put_u64(&mut file, 0x230, b_off as u64);
        put_u32(&mut file, 0x238, 7);
        put_u32(&mut file, 0x23c, 5);

        // Path strings.
        let path_a_off = paths_off;
        file[path_a_off..path_a_off + IMAGE_A_PATH.len()]
            .copy_from_slice(IMAGE_A_PATH.as_bytes());
        let path_b_off = path_a_off + IMAGE_A_PATH.len() + 1;
        file[path_b_off..path_b_off + IMAGE_B_PATH.len()]
            .copy_from_slice(IMAGE_B_PATH.as_bytes());

        // Image infos: address, modTime, inode, pathFileOffset, pad.
        put_u64(&mut file, 0x240, TEXT_BASE);
        put_u64(&mut file, 0x248, 1_700_000_000);
        put_u64(&mut file, 0x250, 101);
        put_u32(&mut file, 0x258, path_a_off as u32);
        put_u64(&mut file, 0x260, IMAGE_B_ADDR);
        put_u64(&mut file, 0x268, 1_700_000_001);
        put_u64(&mut file, 0x270, 102);
        put_u32(&mut file, 0x278, path_b_off as u32);

        // Image text infos: uuid, loadAddress, textSegmentSize,
        // pathFileOffset.
        put_u64(&mut file, 0x280 + 16, TEXT_BASE);
        put_u32(&mut file, 0x280 + 24, a.file.len() as u32);
        put_u32(&mut file, 0x280 + 28, path_a_off as u32);
        put_u64(&mut file, 0x2a0 + 16, IMAGE_B_ADDR);
        put_u32(&mut file, 0x2a0 + 24, b.file.len() as u32);
        put_u32(&mut file, 0x2a0 + 28, path_b_off as u32);

        // Local symbols info at 0x2c0: nlistOffset, nlistCount,
        // stringsOffset, stringsSize, entriesOffset, entriesCount.
        // nlist at 0x2f0, strings at 0x310, entries at 0x2d8.
        put_u32(&mut file, 0x2c0, 0x30); // nlistOffset (0x2c0 + 0x30)
        put_u32(&mut file, 0x2c4, 2); // nlistCount
        put_u32(&mut file, 0x2c8, 0x50); // stringsOffset (0x2c0 + 0x50)
        put_u32(&mut file, 0x2cc, 21); // stringsSize
        put_u32(&mut file, 0x2d0, 0x18); // entriesOffset (0x2c0 + 0x18)
        put_u32(&mut file, 0x2d4, 2); // entriesCount
        // Entries: dylibOffset, nlistStartIndex, nlistCount.
        put_u32(&mut file, 0x2d8, a_off as u32);
        put_u32(&mut file, 0x2dc, 0);
        put_u32(&mut file, 0x2e0, 1);
        put_u32(&mut file, 0x2e4, b_off as u32);
        put_u32(&mut file, 0x2e8, 1);
        put_u32(&mut file, 0x2ec, 1);
        // nlist_64 entries at 0x2f0: strx, type, sect, desc, value.
        put_u32(&mut file, 0x2f0, 0);
        file[0x2f4] = 0x0f;
        file[0x2f5] = 1;
        put_u64(&mut file, 0x2f8, a.symbol_vmaddr);
        put_u32(&mut file, 0x300, 10);
        file[0x304] = 0x0f;
        file[0x305] = 1;
        put_u64(&mut file, 0x308, b.symbol_vmaddr);
        // Strings at 0x310: "_answer_a\0_answer_b\0".
        file[strings_off..strings_off + 9].copy_from_slice(b"_answer_a");
        file[strings_off + 10..strings_off + 19].copy_from_slice(b"_answer_b");

        // Subcache entry at 0x400: uuid, cacheVMOffset, fileOffset.
        put_u64(&mut file, 0x410, 0x200_000);
        put_u64(&mut file, 0x418, b_off as u64);

        // Image bytes.
        file[a_off..a_off + a.file.len()].copy_from_slice(&a.file);
        file[b_off..b_off + b.file.len()].copy_from_slice(&b.file);

        (file, a.symbol_vmaddr, b.symbol_vmaddr)
    }

    #[test]
    fn header_mappings_and_images_parse() {
        let (file, _, _) = build_synthetic_cache();
        let cache = DyldCache::parse(&file).unwrap();
        assert_eq!(cache.header.mapping_count, 2);
        assert_eq!(cache.header.images_count, 2);
        assert_eq!(cache.header.format_version, 3);
        assert_eq!(cache.header.platform, 2);
        assert_eq!(cache.header.cache_type, 1);
        assert_eq!(cache.mappings.len(), 2);
        assert_eq!(cache.mappings[0].address, TEXT_BASE);
        assert_eq!(cache.mappings[0].file_offset, 0x1000);
        assert_eq!(cache.mappings[1].address, IMAGE_B_ADDR);
        assert_eq!(cache.images[0].path, IMAGE_A_PATH);
        assert_eq!(cache.images[1].path, IMAGE_B_PATH);
        assert_eq!(cache.images[1].address, IMAGE_B_ADDR);
        assert_eq!(cache.image_texts.len(), 2);
        assert_eq!(cache.image_texts[0].load_address, TEXT_BASE);
        assert_eq!(cache.image_texts[1].load_address, IMAGE_B_ADDR);
        assert_eq!(cache.subcaches.len(), 1);
        assert_eq!(cache.subcaches[0].cache_vm_offset, 0x200_000);
        assert_eq!(cache.subcaches[0].file_offset, 0x2000);
        assert_eq!(cache.cache_base(), Some(TEXT_BASE));
    }

    #[test]
    fn local_symbols_resolve_to_image_and_address() {
        let (file, a_addr, b_addr) = build_synthetic_cache();
        let cache = DyldCache::parse(&file).unwrap();
        let a = cache.resolve_symbol("_answer_a").unwrap().unwrap();
        assert_eq!(a.image_path, IMAGE_A_PATH);
        assert_eq!(a.image_index, 0);
        assert_eq!(a.address, a_addr);
        let b = cache.resolve_symbol("_answer_b").unwrap().unwrap();
        assert_eq!(b.image_path, IMAGE_B_PATH);
        assert_eq!(b.image_index, 1);
        assert_eq!(b.address, b_addr);
        assert!(cache.resolve_symbol("_missing").unwrap().is_none());
    }

    #[test]
    fn export_trie_resolves_per_image() {
        let (file, a_addr, b_addr) = build_synthetic_cache();
        let cache = DyldCache::parse(&file).unwrap();
        assert_eq!(
            cache.resolve_export(IMAGE_A_PATH, "_answer_a").unwrap(),
            Some(a_addr)
        );
        assert_eq!(
            cache.resolve_export(IMAGE_B_PATH, "_answer_b").unwrap(),
            Some(b_addr)
        );
        assert_eq!(
            cache.resolve_export(IMAGE_A_PATH, "_answer_b").unwrap(),
            None
        );
        assert!(cache
            .resolve_export("@rpath/nope.dylib", "_answer_a")
            .is_err());
    }

    #[test]
    fn load_image_parses_macho_and_slide_is_right() {
        let (file, _, _) = build_synthetic_cache();
        let cache = DyldCache::parse(&file).unwrap();
        let (image, bytes) = cache.load_image(IMAGE_A_PATH).unwrap();
        assert_eq!(image.install_name.as_deref(), Some(IMAGE_A_PATH));
        assert!(image.segments.iter().any(|s| s.name == "__TEXT"));
        assert!(image.segments.iter().any(|s| s.name == "__DATA"));
        assert!(!bytes.is_empty());
        assert_eq!(cache.slide_for(IMAGE_A_PATH).unwrap(), 0);
        assert_eq!(cache.slide_for(IMAGE_B_PATH).unwrap(), 0x200_000);
        assert!(cache.load_image("@rpath/nope.dylib").is_err());
    }

    #[test]
    fn subcache_lookup_by_address() {
        let (file, _, _) = build_synthetic_cache();
        let cache = DyldCache::parse(&file).unwrap();
        // Image A sits below the subcache offset: no subcache.
        assert!(cache.subcache_for(TEXT_BASE).is_none());
        // Image B sits at cache base + 0x200000: the subcache.
        let sub = cache.subcache_for(IMAGE_B_ADDR).unwrap();
        assert_eq!(sub.file_offset, 0x2000);
    }

    #[test]
    fn bad_magic_and_truncation_fail() {
        let (mut file, _, _) = build_synthetic_cache();
        file[0] = b'x';
        assert!(matches!(
            DyldCache::parse(&file),
            Err(CacheError::BadMagic)
        ));
        let (file, _, _) = build_synthetic_cache();
        assert!(matches!(
            DyldCache::parse(&file[..100]),
            Err(CacheError::Truncated { .. })
        ));
        // A mapping count that points past the file fails.
        let mut file2 = file.clone();
        put_u32(&mut file2, 20, 1_000_001);
        assert!(matches!(
            DyldCache::parse(&file2),
            Err(CacheError::InvalidHeader(_))
        ));
    }

    /// Integration proof. AArch64 only: resolve `_answer_b`
    /// from the synthetic cache, load its image, materialize it
    /// at its cache slide, and invoke a guest block whose invoke
    /// function is the loaded `_get_answer` symbol. The block
    /// returns 42.
    #[cfg(all(test, target_arch = "aarch64"))]
    mod integration {
        use super::*;
        use guest_memory::{RealMapping, PROT_READ, PROT_WRITE};
        use macho_loader::{materialize_fixed, ImageLoader, MachOLoader};
        use objc_runtime::blocks::{invoke_block, BLOCK_IS_GLOBAL};

        #[test]
        fn cache_symbol_loads_and_block_returns_42() {
            let (file, _, b_addr) = build_synthetic_cache();
            let cache = DyldCache::parse(&file).unwrap();
            let symbol = cache.resolve_symbol("_answer_b").unwrap().unwrap();
            assert_eq!(symbol.address, b_addr);
            let slide = cache.slide_for(IMAGE_B_PATH).unwrap();
            assert_eq!(slide, 0x200_000);
            let (image, bytes) = cache.load_image(IMAGE_B_PATH).unwrap();
            let mut loader = MachOLoader::with_slide(slide).unwrap();
            let loaded = loader.map_image(&image, &bytes).unwrap();
            let real = materialize_fixed(&loaded, &loader.memory).unwrap();
            let answer_guest = b_addr + slide;
            let answer_host = real.host_addr(answer_guest).unwrap() as u64;
            assert_eq!(answer_host, answer_guest);

            // Block literal in guest memory: isa 0, flags global,
            // invoke = the loaded _get_answer, descriptor after it.
            // _get_answer ignores its arguments and returns 42.
            let mut data = vec![0u8; 4096];
            let block_off = 0usize;
            let desc_off = 64usize;
            let put_u64 = |data: &mut [u8], off: usize, v: u64| {
                data[off..off + 8].copy_from_slice(&v.to_le_bytes());
            };
            put_u64(&mut data, block_off, 0); // isa
            data[block_off + 8..block_off + 12]
                .copy_from_slice(&BLOCK_IS_GLOBAL.to_le_bytes());
            put_u64(&mut data, block_off + 16, answer_host); // invoke
            let mut data_map = RealMapping::new_with_prot(&data, PROT_READ | PROT_WRITE).unwrap();
            let data_base = data_map.as_ptr() as u64;
            put_u64(
                &mut data_map.as_mut_slice(),
                block_off + 24,
                data_base + desc_off as u64,
            ); // descriptor
            put_u64(&mut data_map.as_mut_slice(), desc_off + 8, 40); // size

            let stack = RealMapping::new_stack(64 * 1024).unwrap();
            let top = stack.as_ptr() as u64 + stack.len() as u64;
            let ret = invoke_block(data_base + block_off as u64, &[], top).unwrap();
            assert_eq!(ret, 42);
            drop(stack);
            drop(data_map);
            drop(real);
        }
    }
}
