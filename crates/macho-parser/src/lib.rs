//! Bounds-checked parser for 64-bit Mach-O binaries.
//!
//! Parses headers, load commands, segments, sections, dylib dependencies,
//! and records the offsets of the export trie and chained fixups.
//! The export trie and chained fixups are not walked in v0.1.

pub mod round2;
pub mod round3;

pub use round2::{
    find_chained_fixups, find_code_signature, find_dyld_info_only, find_exports_trie,
    lookup_export, walk_arm64e_chain, walk_exports, ChainFixup, ChainFixupKind,
    ChainedFixupsHeader, ChainedStarts, CodeSignature, DataRegion, DyldInfoOnly, ExportEntry,
    ExportSymbolKind, LoadCommandView,
};
pub use round3::{
    data_in_code_at, decode_function_starts, decode_section_attributes, decode_segment_flags,
    decode_source_version, decode_version, encode_version, export_trie_stats,
    find_build_version, find_data_in_code, find_dylib_code_sign_drs, find_function_starts,
    find_linkedit_data, find_linker_options, find_notes, find_source_version,
    function_containing, parse_chained_segment_starts, parse_data_in_code, platform_name,
    pointer_format_name, pointer_format_size, rebase_target_is_offset, section_type, tool_name,
    validate_chained_fixups, version_min_commands, BuildToolVersion, BuildVersion,
    ChainedFixupsValidation, ChainedSegmentStarts, CodeSignDrs, DataInCodeEntry, DataInCodeKind,
    ExportTrieStats, MachONote, SectionAttributes, SectionType, SegmentFlags, VersionMin,
};

use std::fmt;

pub const MH_MAGIC_64: u32 = 0xfeed_facf;
pub const CPU_TYPE_ARM64: u32 = 0x0100_000c;
pub const CPU_SUBTYPE_ARM64_ALL: u32 = 0;
pub const CPU_SUBTYPE_ARM64E: u32 = 2;

pub const MH_OBJECT: u32 = 0x1;
pub const MH_EXECUTE: u32 = 0x2;
pub const MH_DYLIB: u32 = 0x6;
pub const MH_BUNDLE: u32 = 0x8;

pub const LC_SEGMENT_64: u32 = 0x19;
pub const LC_SYMTAB: u32 = 0x2;
pub const LC_DYLD_INFO_ONLY: u32 = 0x22;
pub const LC_LOAD_DYLIB: u32 = 0xc;
pub const LC_ID_DYLIB: u32 = 0xd;
pub const LC_LOAD_WEAK_DYLIB: u32 = 0x18;
pub const LC_RPATH: u32 = 0x1c;
pub const LC_UUID: u32 = 0x1b;
pub const LC_MAIN: u32 = 0x28;
pub const LC_BUILD_VERSION: u32 = 0x32;
pub const LC_DYLD_EXPORTS_TRIE: u32 = 0x33;
pub const LC_DYLD_CHAINED_FIXUPS: u32 = 0x34;
pub const LC_ENCRYPTION_INFO: u32 = 0x21;
pub const LC_ENCRYPTION_INFO_64: u32 = 0x2c;
pub const LC_REQ_DYLD: u32 = 0x8000_0000;

/// Maximum load commands, segments, or sections accepted. Guards against
/// a crafted header claiming millions of entries.
pub const MAX_LOAD_COMMANDS: u32 = 1024;
pub const MAX_SEGMENTS: usize = 256;
pub const MAX_SECTIONS_PER_SEGMENT: u32 = 256;
pub const MAX_NAME_LEN: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MachOError {
    Truncated { expected: usize, actual: usize },
    InvalidMagic(u32),
    UnsupportedCpu { cpu_type: u32, cpu_subtype: u32 },
    InvalidLoadCommand(u32),
    InvalidCommandSize { cmd: u32, size: u32 },
    InvalidString { field: &'static str },
    Oversized { field: &'static str, value: u64 },
    InvalidOffset { field: &'static str, offset: u64 },
}

impl fmt::Display for MachOError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated { expected, actual } => {
                write!(f, "truncated file: need {expected} bytes, have {actual}")
            }
            Self::InvalidMagic(m) => write!(f, "invalid Mach-O magic: 0x{m:08x}"),
            Self::UnsupportedCpu { cpu_type, cpu_subtype } => write!(
                f,
                "unsupported CPU type 0x{cpu_type:08x} subtype {cpu_subtype}"
            ),
            Self::InvalidLoadCommand(c) => write!(f, "invalid load command 0x{c:08x}"),
            Self::InvalidCommandSize { cmd, size } => {
                write!(f, "load command 0x{cmd:08x} has invalid size {size}")
            }
            Self::InvalidString { field } => write!(f, "invalid string in {field}"),
            Self::Oversized { field, value } => write!(f, "{field} is oversized: {value}"),
            Self::InvalidOffset { field, offset } => {
                write!(f, "{field} offset is out of bounds: {offset}")
            }
        }
    }
}

impl std::error::Error for MachOError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Architecture {
    Arm64,
    Arm64e,
    Arm64Other(u32),
}

impl fmt::Display for Architecture {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Arm64 => write!(f, "arm64"),
            Self::Arm64e => write!(f, "arm64e"),
            Self::Arm64Other(s) => write!(f, "arm64 (subtype {s})"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileType {
    Object,
    Execute,
    Dylib,
    Bundle,
    Unknown(u32),
}

impl fmt::Display for FileType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Object => write!(f, "MH_OBJECT"),
            Self::Execute => write!(f, "MH_EXECUTE"),
            Self::Dylib => write!(f, "MH_DYLIB"),
            Self::Bundle => write!(f, "MH_BUNDLE"),
            Self::Unknown(v) => write!(f, "unknown file type 0x{v:x}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Region {
    pub offset: u32,
    pub size: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    pub name: String,
    pub segment_name: String,
    pub addr: u64,
    pub size: u64,
    pub offset: u32,
    pub flags: u32,
}

impl Section {
    /// The section's type: the low byte of its flags
    /// (`S_INIT_FUNC_OFFSETS`, `S_MOD_INIT_FUNC_POINTERS`, ...).
    pub fn section_type(&self) -> SectionType {
        section_type(self.flags)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    pub name: String,
    pub vmaddr: u64,
    pub vmsize: u64,
    pub fileoff: u64,
    pub filesize: u64,
    pub maxprot: u32,
    pub initprot: u32,
    pub flags: u32,
    pub sections: Vec<Section>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dependency {
    pub name: String,
    pub weak: bool,
    pub timestamp: u32,
    pub current_version: u32,
    pub compatibility_version: u32,
}

/// One `LC_DYLD_INFO` / `LC_DYLD_INFO_ONLY` command: the five
/// opcode-stream and trie ranges, each an offset and a size into
/// the file. The dyld-compat crate interprets the streams.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DyldInfo {
    pub rebase_offset: u32,
    pub rebase_size: u32,
    pub bind_offset: u32,
    pub bind_size: u32,
    pub weak_bind_offset: u32,
    pub weak_bind_size: u32,
    pub lazy_bind_offset: u32,
    pub lazy_bind_size: u32,
    pub export_offset: u32,
    pub export_size: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Symtab {
    pub symbol_offset: u32,
    pub symbol_count: u32,
    pub string_offset: u32,
    pub string_size: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MachOImage {
    pub architecture: Architecture,
    pub file_type: FileType,
    pub flags: u32,
    pub segments: Vec<Segment>,
    pub dependencies: Vec<Dependency>,
    /// LC_ID_DYLIB install name of this image, if it is a dylib.
    pub install_name: Option<String>,
    pub rpaths: Vec<String>,
    /// LC_DYLD_EXPORTS_TRIE payload. Recorded, not walked, in v0.1.
    pub exports_trie: Option<Region>,
    /// LC_DYLD_CHAINED_FIXUPS payload. Recorded, not walked, in v0.1.
    pub chained_fixups: Option<Region>,
    pub dyld_info: Option<DyldInfo>,
    pub symtab: Option<Symtab>,
    pub entry_offset: Option<u64>,
    pub uuid: Option<[u8; 16]>,
    pub build_platform: Option<u32>,
    /// LC_ENCRYPTION_INFO_64 payload, when present. A nonzero
    /// `cryptid` means the file is encrypted; recorded, never
    /// decrypted here.
    pub encryption_info: Option<EncryptionInfo64>,
    pub load_command_kinds: Vec<u32>,
}

impl MachOImage {
    /// Unslid address of the mach header: the vmaddr of the
    /// segment whose file range covers offset 0 (the header
    /// sits at file offset 0), adjusted by that segment's
    /// fileoff. `LC_MAIN.entryoff` and `S_INIT_FUNC_OFFSETS`
    /// entries are offsets from this address, which is not
    /// necessarily the first `__TEXT` segment's vmaddr in a
    /// split-`__TEXT` image. Returns `None` when no segment
    /// covers the header.
    pub fn header_vmaddr(&self) -> Option<u64> {
        self.segments
            .iter()
            .find(|s| s.fileoff == 0 && s.filesize > 0)
            .or_else(|| self.segments.iter().find(|s| s.fileoff == 0))
            .map(|s| s.vmaddr)
    }
}

/// One LC_ENCRYPTION_INFO_64 command: the file range that is
/// encrypted and whether encryption is active. `cryptid` is 0 for
/// an unencrypted binary and nonzero (usually 1) for an encrypted
/// one, per `mach-o/loader.h`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EncryptionInfo64 {
    pub cryptoff: u32,
    pub cryptsize: u32,
    pub cryptid: u32,
}

impl EncryptionInfo64 {
    pub fn is_encrypted(&self) -> bool {
        self.cryptid != 0
    }
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8], pos: usize) -> Self {
        Self { data, pos }
    }

    fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    fn read_u32(&mut self) -> Result<u32, MachOError> {
        let bytes = self.read_bytes(4)?;
        Ok(u32::from_le_bytes(bytes.try_into().unwrap()))
    }

    fn read_u64(&mut self) -> Result<u64, MachOError> {
        let bytes = self.read_bytes(8)?;
        Ok(u64::from_le_bytes(bytes.try_into().unwrap()))
    }

    fn read_bytes(&mut self, n: usize) -> Result<&'a [u8], MachOError> {
        if self.remaining() < n {
            return Err(MachOError::Truncated {
                expected: self.pos + n,
                actual: self.data.len(),
            });
        }
        let out = &self.data[self.pos..self.pos + n];
        self.pos += n;
        Ok(out)
    }

    fn read_fixed_string(&mut self, n: usize, field: &'static str) -> Result<String, MachOError> {
        let bytes = self.read_bytes(n)?;
        let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
        let text = std::str::from_utf8(&bytes[..end])
            .map_err(|_| MachOError::InvalidString { field })?;
        Ok(text.to_string())
    }
}

fn cstring_in(
    data: &[u8],
    start: usize,
    limit: usize,
    field: &'static str,
) -> Result<String, MachOError> {
    if start >= limit || limit > data.len() {
        return Err(MachOError::InvalidOffset {
            field,
            offset: start as u64,
        });
    }
    let slice = &data[start..limit];
    let end = slice
        .iter()
        .position(|b| *b == 0)
        .ok_or(MachOError::InvalidString { field })?;
    if end > MAX_NAME_LEN {
        return Err(MachOError::Oversized {
            field,
            value: end as u64,
        });
    }
    let text = std::str::from_utf8(&slice[..end])
        .map_err(|_| MachOError::InvalidString { field })?;
    Ok(text.to_string())
}

fn check_region(
    data_len: usize,
    offset: u32,
    size: u32,
    field: &'static str,
) -> Result<(), MachOError> {
    if size == 0 {
        return Ok(());
    }
    let end = (offset as u64)
        .checked_add(size as u64)
        .ok_or(MachOError::Oversized {
            field,
            value: u64::from(offset) + u64::from(size),
        })?;
    if end > data_len as u64 {
        return Err(MachOError::InvalidOffset { field, offset: end });
    }
    Ok(())
}

pub trait MachOParser {
    fn parse(data: &[u8]) -> Result<MachOImage, MachOError>;
}

pub struct Parser;

impl MachOParser for Parser {
    fn parse(data: &[u8]) -> Result<MachOImage, MachOError> {
        if data.len() < 32 {
            return Err(MachOError::Truncated {
                expected: 32,
                actual: data.len(),
            });
        }
        let mut r = Reader::new(data, 0);
        let magic = r.read_u32()?;
        if magic != MH_MAGIC_64 {
            return Err(MachOError::InvalidMagic(magic));
        }
        let cpu_type = r.read_u32()?;
        let cpu_subtype = r.read_u32()?;
        if cpu_type != CPU_TYPE_ARM64 {
            return Err(MachOError::UnsupportedCpu {
                cpu_type,
                cpu_subtype,
            });
        }
        let architecture = match cpu_subtype {
            CPU_SUBTYPE_ARM64_ALL => Architecture::Arm64,
            CPU_SUBTYPE_ARM64E => Architecture::Arm64e,
            other => Architecture::Arm64Other(other),
        };
        let file_type_raw = r.read_u32()?;
        let file_type = match file_type_raw {
            MH_OBJECT => FileType::Object,
            MH_EXECUTE => FileType::Execute,
            MH_DYLIB => FileType::Dylib,
            MH_BUNDLE => FileType::Bundle,
            other => FileType::Unknown(other),
        };
        let ncmds = r.read_u32()?;
        let sizeofcmds = r.read_u32()?;
        let flags = r.read_u32()?;
        let _reserved = r.read_u32()?;

        if ncmds > MAX_LOAD_COMMANDS {
            return Err(MachOError::Oversized {
                field: "ncmds",
                value: u64::from(ncmds),
            });
        }
        if (sizeofcmds as usize) > data.len().saturating_sub(32) {
            return Err(MachOError::Oversized {
                field: "sizeofcmds",
                value: u64::from(sizeofcmds),
            });
        }

        let mut image = MachOImage {
            architecture,
            file_type,
            flags,
            segments: Vec::new(),
            dependencies: Vec::new(),
            install_name: None,
            rpaths: Vec::new(),
            exports_trie: None,
            chained_fixups: None,
            dyld_info: None,
            symtab: None,
            entry_offset: None,
            uuid: None,
            build_platform: None,
            encryption_info: None,
            load_command_kinds: Vec::new(),
        };

        let commands_end = 32usize
            .checked_add(sizeofcmds as usize)
            .ok_or(MachOError::Oversized {
                field: "sizeofcmds",
                value: u64::from(sizeofcmds),
            })?;
        let mut pos = 32usize;
        for _ in 0..ncmds {
            if pos + 8 > commands_end || pos + 8 > data.len() {
                return Err(MachOError::Truncated {
                    expected: pos + 8,
                    actual: data.len(),
                });
            }
            let cmd = u32::from_le_bytes(data[pos..pos + 4].try_into().unwrap());
            let cmdsize = u32::from_le_bytes(data[pos + 4..pos + 8].try_into().unwrap());
            if cmdsize < 8 {
                return Err(MachOError::InvalidCommandSize { cmd, size: cmdsize });
            }
            if (cmdsize as usize) > commands_end.saturating_sub(pos) {
                return Err(MachOError::InvalidCommandSize { cmd, size: cmdsize });
            }
            let base_cmd = cmd & !LC_REQ_DYLD;
            image.load_command_kinds.push(base_cmd);
            let cmd_end = pos + cmdsize as usize;
            parse_load_command(data, pos, base_cmd, cmd, cmdsize, &mut image)?;
            pos = cmd_end;
        }

        Ok(image)
    }
}

fn parse_load_command(
    data: &[u8],
    pos: usize,
    base_cmd: u32,
    cmd: u32,
    cmdsize: u32,
    image: &mut MachOImage,
) -> Result<(), MachOError> {
    match base_cmd {
        LC_SEGMENT_64 => parse_segment(data, pos, cmdsize, image),
        LC_LOAD_DYLIB | LC_LOAD_WEAK_DYLIB => {
            parse_dylib(data, pos, cmdsize, base_cmd == LC_LOAD_WEAK_DYLIB, image)
        }
        LC_ID_DYLIB => {
            let mut r = Reader::new(data, pos + 8);
            let name_off = r.read_u32()? as usize;
            let _timestamp = r.read_u32()?;
            let _current_version = r.read_u32()?;
            let _compat_version = r.read_u32()?;
            if name_off >= cmdsize as usize {
                return Err(MachOError::InvalidOffset {
                    field: "dylib install name",
                    offset: name_off as u64,
                });
            }
            let name = cstring_in(data, pos + name_off, pos + cmdsize as usize, "dylib name")?;
            image.install_name = Some(name);
            Ok(())
        }
        LC_RPATH => {
            let mut r = Reader::new(data, pos + 8);
            let path_off = r.read_u32()? as usize;
            if path_off >= cmdsize as usize {
                return Err(MachOError::InvalidOffset {
                    field: "rpath",
                    offset: path_off as u64,
                });
            }
            let path = cstring_in(data, pos + path_off, pos + cmdsize as usize, "rpath")?;
            image.rpaths.push(path);
            Ok(())
        }
        LC_DYLD_INFO_ONLY => {
            let mut r = Reader::new(data, pos + 8);
            let rebase_off = r.read_u32()?;
            let rebase_size = r.read_u32()?;
            let bind_off = r.read_u32()?;
            let bind_size = r.read_u32()?;
            let weak_off = r.read_u32()?;
            let weak_size = r.read_u32()?;
            let lazy_off = r.read_u32()?;
            let lazy_size = r.read_u32()?;
            let export_off = r.read_u32()?;
            let export_size = r.read_u32()?;
            check_region(data.len(), rebase_off, rebase_size, "dyld rebase opcodes")?;
            check_region(data.len(), bind_off, bind_size, "dyld bind opcodes")?;
            check_region(data.len(), weak_off, weak_size, "dyld weak bind opcodes")?;
            check_region(data.len(), lazy_off, lazy_size, "dyld lazy bind opcodes")?;
            check_region(data.len(), export_off, export_size, "dyld export trie")?;
            image.dyld_info = Some(DyldInfo {
                rebase_offset: rebase_off,
                rebase_size,
                bind_offset: bind_off,
                bind_size,
                weak_bind_offset: weak_off,
                weak_bind_size: weak_size,
                lazy_bind_offset: lazy_off,
                lazy_bind_size: lazy_size,
                export_offset: export_off,
                export_size,
            });
            if export_size > 0 {
                image.exports_trie = Some(Region {
                    offset: export_off,
                    size: export_size,
                });
            }
            Ok(())
        }
        LC_DYLD_EXPORTS_TRIE => {
            // linkedit_data_command is 16 bytes: cmd, cmdsize,
            // dataoff, datasize. A smaller cmdsize cannot hold both
            // fields, so reject it instead of reading past the command.
            if cmdsize < 16 {
                return Err(MachOError::InvalidCommandSize { cmd, size: cmdsize });
            }
            let mut r = Reader::new(data, pos + 8);
            let off = r.read_u32()?;
            let size = r.read_u32()?;
            check_region(data.len(), off, size, "exports trie")?;
            image.exports_trie = Some(Region { offset: off, size });
            Ok(())
        }
        LC_DYLD_CHAINED_FIXUPS => {
            if cmdsize < 16 {
                return Err(MachOError::InvalidCommandSize { cmd, size: cmdsize });
            }
            let mut r = Reader::new(data, pos + 8);
            let off = r.read_u32()?;
            let size = r.read_u32()?;
            check_region(data.len(), off, size, "chained fixups")?;
            image.chained_fixups = Some(Region { offset: off, size });
            Ok(())
        }
        LC_ENCRYPTION_INFO | LC_ENCRYPTION_INFO_64 => {
            // encryption_info_command is 20 bytes (cmd, cmdsize,
            // cryptoff, cryptsize, cryptid); the 64-bit form adds
            // a pad word. Both record into `encryption_info` so
            // callers see one shape. The encrypted region is
            // bounds-checked only when encryption is active
            // (cryptid nonzero): decrypted dumps keep the command
            // with cryptid 0 and a stale region that may point
            // past the rebuilt file.
            let min_size = if cmd == LC_ENCRYPTION_INFO_64 { 24 } else { 20 };
            if cmdsize < min_size {
                return Err(MachOError::InvalidCommandSize { cmd, size: cmdsize });
            }
            let mut r = Reader::new(data, pos + 8);
            let cryptoff = r.read_u32()?;
            let cryptsize = r.read_u32()?;
            let cryptid = r.read_u32()?;
            let _pad = r.read_u32()?;
            // The region is only meaningful while encryption is
            // active. Decrypted dumps clear cryptid but leave
            // stale cryptoff/cryptsize behind, sometimes pointing
            // outside the re-packed file; with cryptid 0 the code
            // is in clear and the stale range is ignored.
            if cryptid != 0 {
                check_region(data.len(), cryptoff, cryptsize, "encrypted region")?;
            }
            image.encryption_info = Some(EncryptionInfo64 {
                cryptoff,
                cryptsize,
                cryptid,
            });
            Ok(())
        }
        LC_ENCRYPTION_INFO => {
            // encryption_info_command is 20 bytes: cmd, cmdsize,
            // cryptoff, cryptsize, cryptid. Recorded the same way
            // so the refusal logic sees a nonzero cryptid even
            // when a tool emitted the 32-bit form.
            if cmdsize < 20 {
                return Err(MachOError::InvalidCommandSize { cmd, size: cmdsize });
            }
            let mut r = Reader::new(data, pos + 8);
            let cryptoff = r.read_u32()?;
            let cryptsize = r.read_u32()?;
            let cryptid = r.read_u32()?;
            if cryptid != 0 {
                check_region(data.len(), cryptoff, cryptsize, "encrypted region")?;
            }
            image.encryption_info = Some(EncryptionInfo64 {
                cryptoff,
                cryptsize,
                cryptid,
            });
            Ok(())
        }
        LC_SYMTAB => {
            let mut r = Reader::new(data, pos + 8);
            let symoff = r.read_u32()?;
            let nsyms = r.read_u32()?;
            let stroff = r.read_u32()?;
            let strsize = r.read_u32()?;
            check_region(data.len(), stroff, strsize, "string table")?;
            image.symtab = Some(Symtab {
                symbol_offset: symoff,
                symbol_count: nsyms,
                string_offset: stroff,
                string_size: strsize,
            });
            Ok(())
        }
        LC_MAIN => {
            let mut r = Reader::new(data, pos + 8);
            let entryoff = r.read_u64()?;
            let _stacksize = r.read_u64()?;
            image.entry_offset = Some(entryoff);
            Ok(())
        }
        LC_UUID => {
            if cmdsize < 24 {
                return Err(MachOError::InvalidCommandSize { cmd, size: cmdsize });
            }
            let mut uuid = [0u8; 16];
            uuid.copy_from_slice(&data[pos + 8..pos + 24]);
            image.uuid = Some(uuid);
            Ok(())
        }
        LC_BUILD_VERSION => {
            let mut r = Reader::new(data, pos + 8);
            let platform = r.read_u32()?;
            let _minos = r.read_u32()?;
            let _sdk = r.read_u32()?;
            let _ntools = r.read_u32()?;
            image.build_platform = Some(platform);
            Ok(())
        }
        _ => Ok(()),
    }
}

fn parse_segment(
    data: &[u8],
    pos: usize,
    cmdsize: u32,
    image: &mut MachOImage,
) -> Result<(), MachOError> {
    if image.segments.len() >= MAX_SEGMENTS {
        return Err(MachOError::Oversized {
            field: "segments",
            value: image.segments.len() as u64,
        });
    }
    if cmdsize < 72 {
        return Err(MachOError::InvalidCommandSize {
            cmd: LC_SEGMENT_64,
            size: cmdsize,
        });
    }
    let mut r = Reader::new(data, pos + 8);
    let name = r.read_fixed_string(16, "segment name")?;
    let vmaddr = r.read_u64()?;
    let vmsize = r.read_u64()?;
    let fileoff = r.read_u64()?;
    let filesize = r.read_u64()?;
    let maxprot = r.read_u32()?;
    let initprot = r.read_u32()?;
    let nsects = r.read_u32()?;
    let flags = r.read_u32()?;
    if nsects > MAX_SECTIONS_PER_SEGMENT {
        return Err(MachOError::Oversized {
            field: "nsects",
            value: u64::from(nsects),
        });
    }
    let needed = 72usize
        .checked_add(80usize * nsects as usize)
        .ok_or(MachOError::Oversized {
            field: "nsects",
            value: u64::from(nsects),
        })?;
    if (cmdsize as usize) < needed {
        return Err(MachOError::InvalidCommandSize {
            cmd: LC_SEGMENT_64,
            size: cmdsize,
        });
    }
    if filesize > 0 {
        let end = fileoff.checked_add(filesize).ok_or(MachOError::Oversized {
            field: "segment filesize",
            value: filesize,
        })?;
        if end > data.len() as u64 {
            return Err(MachOError::InvalidOffset {
                field: "segment file range",
                offset: end,
            });
        }
    }
    let mut sections = Vec::with_capacity(nsects as usize);
    let mut spos = pos + 72;
    for _ in 0..nsects {
        let mut sr = Reader::new(data, spos);
        let sect_name = sr.read_fixed_string(16, "section name")?;
        let seg_name = sr.read_fixed_string(16, "section segment name")?;
        let addr = sr.read_u64()?;
        let size = sr.read_u64()?;
        let offset = sr.read_u32()?;
        let _align = sr.read_u32()?;
        let _reloff = sr.read_u32()?;
        let _nreloc = sr.read_u32()?;
        let sect_flags = sr.read_u32()?;
        if offset > 0 && size > 0 {
            let end = (offset as u64).checked_add(size).ok_or(MachOError::Oversized {
                field: "section size",
                value: size,
            })?;
            if end > data.len() as u64 {
                return Err(MachOError::InvalidOffset {
                    field: "section file range",
                    offset: end,
                });
            }
        }
        sections.push(Section {
            name: sect_name,
            segment_name: seg_name,
            addr,
            size,
            offset,
            flags: sect_flags,
        });
        spos += 80;
    }
    image.segments.push(Segment {
        name,
        vmaddr,
        vmsize,
        fileoff,
        filesize,
        maxprot,
        initprot,
        flags,
        sections,
    });
    Ok(())
}

fn parse_dylib(
    data: &[u8],
    pos: usize,
    cmdsize: u32,
    weak: bool,
    image: &mut MachOImage,
) -> Result<(), MachOError> {
    let mut r = Reader::new(data, pos + 8);
    let name_off = r.read_u32()? as usize;
    let timestamp = r.read_u32()?;
    let current_version = r.read_u32()?;
    let compat_version = r.read_u32()?;
    if name_off >= cmdsize as usize {
        return Err(MachOError::InvalidOffset {
            field: "dylib name",
            offset: name_off as u64,
        });
    }
    let name = cstring_in(data, pos + name_off, pos + cmdsize as usize, "dylib name")?;
    image.dependencies.push(Dependency {
        name,
        weak,
        timestamp,
        current_version,
        compatibility_version: compat_version,
    });
    Ok(())
}

/// Convenience wrapper: parse with the default parser.
pub fn parse(data: &[u8]) -> Result<MachOImage, MachOError> {
    Parser::parse(data)
}

#[cfg(test)]
mod tests {
    use super::*;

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

    /// One __TEXT segment with one __text section, plus one LC_LOAD_DYLIB.
    /// Segment file range is 0 bytes so the file is header + load commands only.
    fn synthetic_macho() -> Vec<u8> {
        synthetic_macho_with_commands(&[])
    }

    fn synthetic_macho_with_commands(extra_cmds: &[&[u8]]) -> Vec<u8> {
        let mut segment_cmd: Vec<u8> = Vec::new();
        push_u32(&mut segment_cmd, LC_SEGMENT_64);
        push_u32(&mut segment_cmd, 72 + 80);
        push_fixed(&mut segment_cmd, "__TEXT", 16);
        push_u64(&mut segment_cmd, 0x1000_0000);
        push_u64(&mut segment_cmd, 0x4000);
        push_u64(&mut segment_cmd, 0);
        push_u64(&mut segment_cmd, 0);
        push_u32(&mut segment_cmd, 7);
        push_u32(&mut segment_cmd, 5);
        push_u32(&mut segment_cmd, 1);
        push_u32(&mut segment_cmd, 0);
        push_fixed(&mut segment_cmd, "__text", 16);
        push_fixed(&mut segment_cmd, "__TEXT", 16);
        push_u64(&mut segment_cmd, 0x1000_0000);
        push_u64(&mut segment_cmd, 0x100);
        push_u32(&mut segment_cmd, 0);
        push_u32(&mut segment_cmd, 2);
        push_u32(&mut segment_cmd, 0);
        push_u32(&mut segment_cmd, 0);
        push_u32(&mut segment_cmd, 0x8000_0400);
        push_u32(&mut segment_cmd, 0);
        push_u32(&mut segment_cmd, 0);
        push_u32(&mut segment_cmd, 0);

        let dylib_name = b"/usr/lib/libSystem.B.dylib\0";
        let dylib_cmdsize = (24 + dylib_name.len() + 7) / 8 * 8;
        let mut dylib_cmd: Vec<u8> = Vec::new();
        push_u32(&mut dylib_cmd, LC_LOAD_DYLIB);
        push_u32(&mut dylib_cmd, dylib_cmdsize as u32);
        push_u32(&mut dylib_cmd, 24);
        push_u32(&mut dylib_cmd, 2);
        push_u32(&mut dylib_cmd, 0);
        push_u32(&mut dylib_cmd, 0);
        dylib_cmd.extend_from_slice(dylib_name);
        dylib_cmd.resize(24 + dylib_cmdsize - 24, 0);
        // Resize above is a no-op guard: rebuild exactly to cmdsize.
        dylib_cmd.truncate(dylib_cmdsize);
        dylib_cmd.resize(dylib_cmdsize, 0);

        let mut sizeofcmds = (segment_cmd.len() + dylib_cmd.len()) as u32;
        for extra in extra_cmds {
            sizeofcmds += extra.len() as u32;
        }
        let ncmds = 2 + extra_cmds.len() as u32;
        let mut buf: Vec<u8> = Vec::new();
        push_u32(&mut buf, MH_MAGIC_64);
        push_u32(&mut buf, CPU_TYPE_ARM64);
        push_u32(&mut buf, CPU_SUBTYPE_ARM64E);
        push_u32(&mut buf, MH_EXECUTE);
        push_u32(&mut buf, ncmds);
        push_u32(&mut buf, sizeofcmds);
        push_u32(&mut buf, 0);
        push_u32(&mut buf, 0);
        buf.extend_from_slice(&segment_cmd);
        buf.extend_from_slice(&dylib_cmd);
        for extra in extra_cmds {
            buf.extend_from_slice(extra);
        }
        buf
    }

    fn encryption_cmd(cryptoff: u32, cryptsize: u32, cryptid: u32) -> Vec<u8> {
        let mut cmd: Vec<u8> = Vec::new();
        push_u32(&mut cmd, LC_ENCRYPTION_INFO_64);
        push_u32(&mut cmd, 24);
        push_u32(&mut cmd, cryptoff);
        push_u32(&mut cmd, cryptsize);
        push_u32(&mut cmd, cryptid);
        push_u32(&mut cmd, 0);
        cmd
    }

    #[test]
    fn parses_synthetic_arm64e_executable() {
        let data = synthetic_macho();
        let image = Parser::parse(&data).expect("synthetic Mach-O should parse");
        assert_eq!(image.architecture, Architecture::Arm64e);
        assert_eq!(image.file_type, FileType::Execute);
        assert_eq!(image.segments.len(), 1);
        let seg = &image.segments[0];
        assert_eq!(seg.name, "__TEXT");
        assert_eq!(seg.vmaddr, 0x1000_0000);
        assert_eq!(seg.vmsize, 0x4000);
        assert_eq!(seg.initprot, 5);
        assert_eq!(seg.sections.len(), 1);
        assert_eq!(seg.sections[0].name, "__text");
        assert_eq!(seg.sections[0].size, 0x100);
        assert_eq!(image.dependencies.len(), 1);
        assert_eq!(
            image.dependencies[0].name,
            "/usr/lib/libSystem.B.dylib"
        );
        assert!(!image.dependencies[0].weak);
        assert_eq!(image.load_command_kinds.len(), 2);
    }

    #[test]
    fn rejects_truncated_file() {
        let data = synthetic_macho();
        let short = &data[..20];
        assert!(matches!(
            Parser::parse(short),
            Err(MachOError::Truncated { .. })
        ));
        let cut_cmds = &data[..40];
        assert!(Parser::parse(cut_cmds).is_err());
    }

    #[test]
    fn rejects_bad_magic() {
        let mut data = synthetic_macho();
        data[0] = 0x00;
        assert!(matches!(
            Parser::parse(&data),
            Err(MachOError::InvalidMagic(_))
        ));
    }

    #[test]
    fn rejects_non_arm64_cpu() {
        let mut data = synthetic_macho();
        data[4..8].copy_from_slice(&0x0100_0007u32.to_le_bytes());
        assert!(matches!(
            Parser::parse(&data),
            Err(MachOError::UnsupportedCpu { .. })
        ));
    }

    #[test]
    fn rejects_oversized_ncmds() {
        let mut data = synthetic_macho();
        data[16..20].copy_from_slice(&5000u32.to_le_bytes());
        assert!(matches!(
            Parser::parse(&data),
            Err(MachOError::Oversized { .. })
        ));
    }

    #[test]
    fn encryption_info_64_records_unencrypted_binary() {
        let cmd = encryption_cmd(32, 16, 0);
        let data = synthetic_macho_with_commands(&[&cmd]);
        let image = Parser::parse(&data).expect("synthetic Mach-O should parse");
        let info = image.encryption_info.expect("encryption info recorded");
        assert_eq!(info.cryptoff, 32);
        assert_eq!(info.cryptsize, 16);
        assert_eq!(info.cryptid, 0);
        assert!(!info.is_encrypted());
    }

    #[test]
    fn encryption_info_64_records_encrypted_binary() {
        let cmd = encryption_cmd(32, 16, 1);
        let data = synthetic_macho_with_commands(&[&cmd]);
        let image = Parser::parse(&data).expect("synthetic Mach-O should parse");
        let info = image.encryption_info.expect("encryption info recorded");
        assert!(info.is_encrypted());
    }

    #[test]
    fn encryption_info_32_records_cryptid() {
        // LC_ENCRYPTION_INFO (0x21), 20 bytes, no pad word.
        let mut cmd = Vec::new();
        push_u32(&mut cmd, LC_ENCRYPTION_INFO);
        push_u32(&mut cmd, 20);
        push_u32(&mut cmd, 32);
        push_u32(&mut cmd, 16);
        push_u32(&mut cmd, 1);
        let data = synthetic_macho_with_commands(&[&cmd]);
        let image = Parser::parse(&data).expect("synthetic Mach-O should parse");
        let info = image.encryption_info.expect("encryption info recorded");
        assert_eq!(info.cryptid, 1);
        assert!(info.is_encrypted());
    }

    #[test]
    fn encryption_info_cryptid_zero_skips_region_check() {
        // Decrypted dump shape: cryptid 0 with a stale region
        // past the end of the rebuilt file still parses.
        let cmd = encryption_cmd(0x1_0000, 0x1000, 0);
        let data = synthetic_macho_with_commands(&[&cmd]);
        let image = Parser::parse(&data).expect("cryptid 0 dump should parse");
        assert!(!image.encryption_info.expect("recorded").is_encrypted());
    }

    #[test]
    fn encryption_info_64_rejects_out_of_bounds_region() {
        let cmd = encryption_cmd(0x1_0000, 0x1000, 1);
        let data = synthetic_macho_with_commands(&[&cmd]);
        assert!(Parser::parse(&data).is_err());
    }

    #[test]
    fn encryption_info_64_cryptid0_ignores_stale_region() {
        // Decrypted dump: cryptid cleared, stale range beyond EOF.
        let cmd = encryption_cmd(0x7fff_0000, 0x1_0000, 0);
        let data = synthetic_macho_with_commands(&[&cmd]);
        let image = Parser::parse(&data).expect("cryptid 0 ignores the stale range");
        let info = image.encryption_info.expect("encryption info recorded");
        assert_eq!(info.cryptid, 0);
        assert!(!info.is_encrypted());
    }

    #[test]
    fn encryption_info_32bit_records_cryptid() {
        let mut cmd: Vec<u8> = Vec::new();
        push_u32(&mut cmd, LC_ENCRYPTION_INFO);
        push_u32(&mut cmd, 20);
        push_u32(&mut cmd, 32);
        push_u32(&mut cmd, 16);
        push_u32(&mut cmd, 1);
        let data = synthetic_macho_with_commands(&[&cmd]);
        let image = Parser::parse(&data).expect("32-bit encryption cmd parses");
        let info = image.encryption_info.expect("encryption info recorded");
        assert!(info.is_encrypted());
    }

    #[test]
    fn encryption_info_64_rejects_short_command() {
        let mut cmd = encryption_cmd(32, 16, 1);
        cmd.truncate(16);
        let data = synthetic_macho_with_commands(&[&cmd]);
        assert!(matches!(
            Parser::parse(&data),
            Err(MachOError::InvalidCommandSize { .. })
        ));
    }
}
