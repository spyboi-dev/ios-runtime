//! Mach-O round 3: the load commands rounds 1-2 recorded but
//! did not decode — function starts, data-in-code, build
//! version and tools, version-min, source version, linker
//! options, code-signing designated requirements, notes — plus
//! segment/section flag decoding, export-trie statistics, and
//! chained-fixups validation.
//!
//! Formats follow `mach-o/loader.h` and `mach-o/fixup-chains.h`.
//! Chained-fixup pointer-format values were verified against
//! LLVM's `BinaryFormat/MachO.h` enum (ARM64E 1, 64 2,
//! 64_OFFSET 6, ARM64E_KERNEL 7, ARM64E_USERLAND 9,
//! ARM64E_USERLAND24 12); round 2's `DYLD_CHAINED_PTR_ARM64E`
//! carried 6, which is `DYLD_CHAINED_PTR_64_OFFSET`, and was
//! corrected to 1 in this round. Every read is bounds-checked;
//! malformed input is a typed error, never a panic.

use crate::round2::{
    find_command, load_commands, parse_chained_fixups_header, parse_chained_starts, read_uleb,
    ChainedFixupsHeader, DataRegion,
};
use crate::{MachOError, Region, LC_DYLD_CHAINED_FIXUPS};

/// Load commands decoded in this round, from `mach-o/loader.h`.
pub const LC_VERSION_MIN_MACOSX: u32 = 0x24;
pub const LC_VERSION_MIN_IPHONEOS: u32 = 0x25;
pub const LC_FUNCTION_STARTS: u32 = 0x26;
pub const LC_DYLD_ENVIRONMENT: u32 = 0x27;
pub const LC_DATA_IN_CODE: u32 = 0x29;
pub const LC_SOURCE_VERSION: u32 = 0x2a;
pub const LC_DYLIB_CODE_SIGN_DRS: u32 = 0x2b;
pub const LC_LINKER_OPTION: u32 = 0x2d;
pub const LC_LINKER_OPTIMIZATION_HINT: u32 = 0x2e;
pub const LC_VERSION_MIN_TVOS: u32 = 0x2f;
pub const LC_VERSION_MIN_WATCHOS: u32 = 0x30;
pub const LC_NOTE: u32 = 0x31;

/// `CSMAGIC_REQUIREMENT`, the magic of a code-signing
/// requirement blob. Code-signing blobs are big-endian.
pub const CSMAGIC_REQUIREMENT: u32 = 0xfade_0c00;

/// Cap on decoded function-start entries.
pub const MAX_FUNCTION_STARTS: usize = 1_000_000;
/// Cap on chained-fixup imports accepted during validation.
pub const MAX_CHAINED_IMPORTS: usize = 1_000_000;

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}

fn u64_at(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap())
}

/// The `linkedit_data_command` payload of the first command of
/// `kind`: a file range. The range itself is not checked here;
/// decoders below check it against the file they are given.
pub fn find_linkedit_data(data: &[u8], kind: u32) -> Result<Option<DataRegion>, MachOError> {
    let Some(view) = find_command(data, kind)? else {
        return Ok(None);
    };
    if view.body.len() < 8 {
        return Err(MachOError::InvalidCommandSize {
            cmd: kind,
            size: view.cmdsize,
        });
    }
    Ok(Some(DataRegion {
        dataoff: u32_at(view.body, 0),
        datasize: u32_at(view.body, 4),
    }))
}

fn region_bytes<'a>(data: &'a [u8], region: DataRegion, field: &'static str) -> Result<&'a [u8], MachOError> {
    let start = region.dataoff as usize;
    let end = start
        .checked_add(region.datasize as usize)
        .ok_or(MachOError::Oversized {
            field,
            value: region.dataoff as u64 + region.datasize as u64,
        })?;
    if end > data.len() {
        return Err(MachOError::InvalidOffset {
            field,
            offset: end as u64,
        });
    }
    Ok(&data[start..end])
}

// ---------------------------------------------------------------------
// LC_FUNCTION_STARTS
// ---------------------------------------------------------------------

/// Decode an `LC_FUNCTION_STARTS` payload: ULEB128 deltas from
/// the previous function start, the first from the base. A zero
/// delta terminates the stream; bytes after it are padding and
/// are ignored. Returns cumulative offsets from the base.
pub fn decode_function_starts(bytes: &[u8]) -> Result<Vec<u64>, MachOError> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    let mut current: u64 = 0;
    while pos < bytes.len() {
        let delta = read_uleb(bytes, &mut pos)?;
        if delta == 0 {
            break;
        }
        current = current.checked_add(delta).ok_or(MachOError::Oversized {
            field: "function start offset",
            value: current,
        })?;
        out.push(current);
        if out.len() > MAX_FUNCTION_STARTS {
            return Err(MachOError::Oversized {
                field: "function starts",
                value: out.len() as u64,
            });
        }
    }
    Ok(out)
}

/// Function start addresses of an image: the decoded offsets
/// added to `base` (the `__TEXT` vmaddr the deltas are relative
/// to). `Ok(None)` when the image has no `LC_FUNCTION_STARTS`.
pub fn find_function_starts(data: &[u8], base: u64) -> Result<Option<Vec<u64>>, MachOError> {
    let Some(region) = find_linkedit_data(data, LC_FUNCTION_STARTS)? else {
        return Ok(None);
    };
    let bytes = region_bytes(data, region, "function starts")?;
    let offsets = decode_function_starts(bytes)?;
    let mut addresses = Vec::with_capacity(offsets.len());
    for offset in offsets {
        addresses.push(base.checked_add(offset).ok_or(MachOError::Oversized {
            field: "function start address",
            value: offset,
        })?);
    }
    Ok(Some(addresses))
}

/// The function containing `address`: the greatest start at or
/// below it, or `None` when the address precedes the first
/// start. `starts` must be sorted, as decoded.
pub fn function_containing(starts: &[u64], address: u64) -> Option<u64> {
    match starts.binary_search(&address) {
        Ok(index) => Some(starts[index]),
        Err(0) => None,
        Err(index) => Some(starts[index - 1]),
    }
}

// ---------------------------------------------------------------------
// LC_DATA_IN_CODE
// ---------------------------------------------------------------------

/// `data_in_code_entry.kind` values, from `mach-o/loader.h`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataInCodeKind {
    Data,
    JumpTable8,
    JumpTable16,
    JumpTable32,
    AbsJumpTable32,
    Unknown(u16),
}

impl DataInCodeKind {
    pub fn from_raw(raw: u16) -> Self {
        match raw {
            1 => Self::Data,
            2 => Self::JumpTable8,
            3 => Self::JumpTable16,
            4 => Self::JumpTable32,
            5 => Self::AbsJumpTable32,
            other => Self::Unknown(other),
        }
    }

    pub fn raw(self) -> u16 {
        match self {
            Self::Data => 1,
            Self::JumpTable8 => 2,
            Self::JumpTable16 => 3,
            Self::JumpTable32 => 4,
            Self::AbsJumpTable32 => 5,
            Self::Unknown(v) => v,
        }
    }

    /// Entry size in bytes for jump-table kinds; `None` for
    /// plain data and unknown kinds.
    pub fn jump_entry_size(self) -> Option<u32> {
        match self {
            Self::JumpTable8 => Some(1),
            Self::JumpTable16 => Some(2),
            Self::JumpTable32 | Self::AbsJumpTable32 => Some(4),
            Self::Data | Self::Unknown(_) => None,
        }
    }
}

/// One `data_in_code_entry`: a byte range inside `__TEXT` that
/// holds data, not instructions. `offset` is from the start of
/// the `__TEXT` segment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DataInCodeEntry {
    pub offset: u32,
    pub length: u16,
    pub kind: DataInCodeKind,
}

impl DataInCodeEntry {
    pub fn contains(&self, offset: u32) -> bool {
        offset >= self.offset && (offset as u64) < self.offset as u64 + self.length as u64
    }

    /// Number of jump-table entries in the range, when the kind
    /// is a jump table and the length divides evenly.
    pub fn jump_entry_count(&self) -> Option<u32> {
        let size = self.kind.jump_entry_size()?;
        if self.length as u32 % size != 0 {
            return None;
        }
        Some(self.length as u32 / size)
    }
}

/// Parse an `LC_DATA_IN_CODE` payload: 8-byte entries
/// (offset u32, length u16, kind u16). A trailing partial
/// entry is an error.
pub fn parse_data_in_code(bytes: &[u8]) -> Result<Vec<DataInCodeEntry>, MachOError> {
    if bytes.len() % 8 != 0 {
        return Err(MachOError::Truncated {
            expected: bytes.len() + (8 - bytes.len() % 8),
            actual: bytes.len(),
        });
    }
    let mut out = Vec::with_capacity(bytes.len() / 8);
    for chunk in bytes.chunks_exact(8) {
        out.push(DataInCodeEntry {
            offset: u32_at(chunk, 0),
            length: u16::from_le_bytes(chunk[4..6].try_into().unwrap()),
            kind: DataInCodeKind::from_raw(u16::from_le_bytes(
                chunk[6..8].try_into().unwrap(),
            )),
        });
    }
    Ok(out)
}

pub fn find_data_in_code(data: &[u8]) -> Result<Option<Vec<DataInCodeEntry>>, MachOError> {
    let Some(region) = find_linkedit_data(data, LC_DATA_IN_CODE)? else {
        return Ok(None);
    };
    Ok(Some(parse_data_in_code(region_bytes(
        data,
        region,
        "data in code",
    )?)?))
}

/// The data-in-code entry covering `offset`, if any. Entries
/// are searched in order; linkers emit them sorted.
pub fn data_in_code_at(entries: &[DataInCodeEntry], offset: u32) -> Option<&DataInCodeEntry> {
    entries.iter().find(|entry| entry.contains(offset))
}

// ---------------------------------------------------------------------
// LC_BUILD_VERSION, LC_VERSION_MIN_*, LC_SOURCE_VERSION
// ---------------------------------------------------------------------

/// Platform values of `LC_BUILD_VERSION`, from
/// `mach-o/loader.h`.
pub const PLATFORM_MACOS: u32 = 1;
pub const PLATFORM_IOS: u32 = 2;
pub const PLATFORM_TVOS: u32 = 3;
pub const PLATFORM_WATCHOS: u32 = 4;
pub const PLATFORM_BRIDGEOS: u32 = 5;
pub const PLATFORM_MACCATALYST: u32 = 6;
pub const PLATFORM_IOSSIMULATOR: u32 = 7;
pub const PLATFORM_TVOSSIMULATOR: u32 = 8;
pub const PLATFORM_WATCHOSSIMULATOR: u32 = 9;
pub const PLATFORM_DRIVERKIT: u32 = 10;
pub const PLATFORM_VISIONOS: u32 = 11;
pub const PLATFORM_VISIONOSSIMULATOR: u32 = 12;
pub const PLATFORM_FIRMWARE: u32 = 13;
pub const PLATFORM_SEPOS: u32 = 14;

/// Tool values of `build_tool_version`, from `mach-o/loader.h`.
pub const TOOL_CLANG: u32 = 1;
pub const TOOL_SWIFT: u32 = 2;
pub const TOOL_LD: u32 = 3;
pub const TOOL_LLD: u32 = 4;
pub const TOOL_METAL: u32 = 5;
pub const TOOL_AIRLLD: u32 = 6;
pub const TOOL_AIRMTLD: u32 = 7;
pub const TOOL_AIRNTLD: u32 = 8;

/// A packed `XXXX.YY.ZZ` version split into its parts.
pub fn decode_version(packed: u32) -> (u32, u32, u32) {
    (packed >> 16, (packed >> 8) & 0xff, packed & 0xff)
}

/// Pack `major.minor.patch` the way `LC_BUILD_VERSION` does.
pub fn encode_version(major: u32, minor: u32, patch: u32) -> u32 {
    (major << 16) | ((minor & 0xff) << 8) | (patch & 0xff)
}

pub fn platform_name(platform: u32) -> Option<&'static str> {
    Some(match platform {
        PLATFORM_MACOS => "macOS",
        PLATFORM_IOS => "iOS",
        PLATFORM_TVOS => "tvOS",
        PLATFORM_WATCHOS => "watchOS",
        PLATFORM_BRIDGEOS => "bridgeOS",
        PLATFORM_MACCATALYST => "Mac Catalyst",
        PLATFORM_IOSSIMULATOR => "iOS Simulator",
        PLATFORM_TVOSSIMULATOR => "tvOS Simulator",
        PLATFORM_WATCHOSSIMULATOR => "watchOS Simulator",
        PLATFORM_DRIVERKIT => "DriverKit",
        PLATFORM_VISIONOS => "visionOS",
        PLATFORM_VISIONOSSIMULATOR => "visionOS Simulator",
        PLATFORM_FIRMWARE => "firmware",
        PLATFORM_SEPOS => "sepOS",
        _ => return None,
    })
}

pub fn tool_name(tool: u32) -> Option<&'static str> {
    Some(match tool {
        TOOL_CLANG => "clang",
        TOOL_SWIFT => "swift",
        TOOL_LD => "ld",
        TOOL_LLD => "lld",
        TOOL_METAL => "metal",
        TOOL_AIRLLD => "airlld",
        TOOL_AIRMTLD => "airmtld",
        TOOL_AIRNTLD => "airntld",
        _ => return None,
    })
}

/// One `build_tool_version` entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BuildToolVersion {
    pub tool: u32,
    pub version: u32,
}

/// One `LC_BUILD_VERSION` command with its tool entries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildVersion {
    pub platform: u32,
    pub minos: u32,
    pub sdk: u32,
    pub tools: Vec<BuildToolVersion>,
}

impl BuildVersion {
    pub fn min_os(&self) -> (u32, u32, u32) {
        decode_version(self.minos)
    }

    pub fn sdk_version(&self) -> (u32, u32, u32) {
        decode_version(self.sdk)
    }

    /// True for the platforms this runtime targets: iOS and
    /// the iOS simulator.
    pub fn is_ios_family(&self) -> bool {
        matches!(self.platform, PLATFORM_IOS | PLATFORM_IOSSIMULATOR)
    }

    /// True when `os` (major, minor, patch) is at least the
    /// minimum OS this image was built for.
    pub fn supports_os(&self, os: (u32, u32, u32)) -> bool {
        os >= self.min_os()
    }

    pub fn tool_version(&self, tool: u32) -> Option<(u32, u32, u32)> {
        self.tools
            .iter()
            .find(|entry| entry.tool == tool)
            .map(|entry| decode_version(entry.version))
    }
}

pub fn find_build_version(data: &[u8]) -> Result<Option<BuildVersion>, MachOError> {
    let Some(view) = find_command(data, crate::LC_BUILD_VERSION)? else {
        return Ok(None);
    };
    if view.body.len() < 16 {
        return Err(MachOError::InvalidCommandSize {
            cmd: crate::LC_BUILD_VERSION,
            size: view.cmdsize,
        });
    }
    let ntools = u32_at(view.body, 12) as usize;
    if ntools > 1024 {
        return Err(MachOError::Oversized {
            field: "build version tools",
            value: ntools as u64,
        });
    }
    if view.body.len() < 16 + ntools * 8 {
        return Err(MachOError::InvalidCommandSize {
            cmd: crate::LC_BUILD_VERSION,
            size: view.cmdsize,
        });
    }
    let mut tools = Vec::with_capacity(ntools);
    for i in 0..ntools {
        let at = 16 + i * 8;
        tools.push(BuildToolVersion {
            tool: u32_at(view.body, at),
            version: u32_at(view.body, at + 4),
        });
    }
    Ok(Some(BuildVersion {
        platform: u32_at(view.body, 0),
        minos: u32_at(view.body, 4),
        sdk: u32_at(view.body, 8),
        tools,
    }))
}

/// One `LC_VERSION_MIN_*` command: the deployment target an
/// older toolchain recorded instead of `LC_BUILD_VERSION`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VersionMin {
    /// The load command kind, which names the platform.
    pub kind: u32,
    pub version: (u32, u32, u32),
    pub sdk: (u32, u32, u32),
}

impl VersionMin {
    pub fn platform_name(&self) -> Option<&'static str> {
        Some(match self.kind {
            LC_VERSION_MIN_MACOSX => "macOS",
            LC_VERSION_MIN_IPHONEOS => "iOS",
            LC_VERSION_MIN_TVOS => "tvOS",
            LC_VERSION_MIN_WATCHOS => "watchOS",
            _ => return None,
        })
    }
}

/// Every `LC_VERSION_MIN_*` command in the image, in order.
pub fn version_min_commands(data: &[u8]) -> Result<Vec<VersionMin>, MachOError> {
    let mut out = Vec::new();
    for view in load_commands(data)? {
        if !matches!(
            view.cmd,
            LC_VERSION_MIN_MACOSX
                | LC_VERSION_MIN_IPHONEOS
                | LC_VERSION_MIN_TVOS
                | LC_VERSION_MIN_WATCHOS
        ) {
            continue;
        }
        if view.body.len() < 8 {
            return Err(MachOError::InvalidCommandSize {
                cmd: view.cmd,
                size: view.cmdsize,
            });
        }
        out.push(VersionMin {
            kind: view.cmd,
            version: decode_version(u32_at(view.body, 0)),
            sdk: decode_version(u32_at(view.body, 4)),
        });
    }
    Ok(out)
}

/// Split an `LC_SOURCE_VERSION` value into its five parts
/// (A.B.C.D.E: 24, 10, 10, 10, and 10 bits).
pub fn decode_source_version(packed: u64) -> [u64; 5] {
    [
        packed >> 40,
        (packed >> 30) & 0x3ff,
        (packed >> 20) & 0x3ff,
        (packed >> 10) & 0x3ff,
        packed & 0x3ff,
    ]
}

pub fn find_source_version(data: &[u8]) -> Result<Option<[u64; 5]>, MachOError> {
    let Some(view) = find_command(data, LC_SOURCE_VERSION)? else {
        return Ok(None);
    };
    if view.body.len() < 8 {
        return Err(MachOError::InvalidCommandSize {
            cmd: LC_SOURCE_VERSION,
            size: view.cmdsize,
        });
    }
    Ok(Some(decode_source_version(u64_at(view.body, 0))))
}

// ---------------------------------------------------------------------
// LC_LINKER_OPTION, LC_DYLIB_CODE_SIGN_DRS, LC_NOTE
// ---------------------------------------------------------------------

/// The strings of every `LC_LINKER_OPTION` command, in order.
/// Each command holds a count followed by that many
/// NUL-terminated strings; a string that does not terminate
/// inside its command is an error.
pub fn find_linker_options(data: &[u8]) -> Result<Vec<String>, MachOError> {
    let mut out = Vec::new();
    for view in load_commands(data)? {
        if view.cmd != LC_LINKER_OPTION {
            continue;
        }
        if view.body.len() < 4 {
            return Err(MachOError::InvalidCommandSize {
                cmd: LC_LINKER_OPTION,
                size: view.cmdsize,
            });
        }
        let count = u32_at(view.body, 0) as usize;
        if count > 4096 {
            return Err(MachOError::Oversized {
                field: "linker options",
                value: count as u64,
            });
        }
        let mut pos = 4usize;
        for _ in 0..count {
            let start = pos;
            while pos < view.body.len() && view.body[pos] != 0 {
                pos += 1;
            }
            if pos >= view.body.len() || pos == start {
                // No terminator, or an empty string where the
                // declared count promised an option (the
                // command's zero padding is not an option).
                return Err(MachOError::InvalidString {
                    field: "linker option",
                });
            }
            let text = std::str::from_utf8(&view.body[start..pos]).map_err(|_| {
                MachOError::InvalidString {
                    field: "linker option",
                }
            })?;
            out.push(text.to_string());
            pos += 1;
        }
    }
    Ok(out)
}

/// An `LC_DYLIB_CODE_SIGN_DRS` record: the designated
/// requirement blob's range and its checked header. The
/// requirement itself is not evaluated here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CodeSignDrs {
    pub region: DataRegion,
    pub magic: u32,
    pub blob_length: u32,
}

pub fn find_dylib_code_sign_drs(data: &[u8]) -> Result<Option<CodeSignDrs>, MachOError> {
    let Some(region) = find_linkedit_data(data, LC_DYLIB_CODE_SIGN_DRS)? else {
        return Ok(None);
    };
    let bytes = region_bytes(data, region, "code sign drs")?;
    if bytes.len() < 8 {
        return Err(MachOError::Truncated {
            expected: 8,
            actual: bytes.len(),
        });
    }
    let magic = u32::from_be_bytes(bytes[0..4].try_into().unwrap());
    if magic != CSMAGIC_REQUIREMENT {
        return Err(MachOError::InvalidMagic(magic));
    }
    let blob_length = u32::from_be_bytes(bytes[4..8].try_into().unwrap());
    if blob_length < 8 || blob_length as usize > bytes.len() {
        return Err(MachOError::InvalidOffset {
            field: "code sign drs length",
            offset: blob_length as u64,
        });
    }
    Ok(Some(CodeSignDrs {
        region,
        magic,
        blob_length,
    }))
}

/// One `LC_NOTE` command: a named blob the linker recorded
/// (for example `__LINKER` notes or build metadata).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MachONote {
    pub owner: String,
    pub offset: u64,
    pub size: u64,
}

/// Every `LC_NOTE` command, in order. The note payload ranges
/// are validated against the file.
pub fn find_notes(data: &[u8]) -> Result<Vec<MachONote>, MachOError> {
    let mut out = Vec::new();
    for view in load_commands(data)? {
        if view.cmd != LC_NOTE {
            continue;
        }
        if view.body.len() < 32 {
            return Err(MachOError::InvalidCommandSize {
                cmd: LC_NOTE,
                size: view.cmdsize,
            });
        }
        let owner_bytes = &view.body[0..16];
        let end = owner_bytes
            .iter()
            .position(|b| *b == 0)
            .unwrap_or(owner_bytes.len());
        let owner = std::str::from_utf8(&owner_bytes[..end])
            .map_err(|_| MachOError::InvalidString { field: "note owner" })?
            .to_string();
        let offset = u64_at(view.body, 16);
        let size = u64_at(view.body, 24);
        let range_end = offset.checked_add(size).ok_or(MachOError::Oversized {
            field: "note range",
            value: offset,
        })?;
        if range_end > data.len() as u64 {
            return Err(MachOError::InvalidOffset {
                field: "note range",
                offset: range_end,
            });
        }
        out.push(MachONote {
            owner,
            offset,
            size,
        });
    }
    Ok(out)
}

// ---------------------------------------------------------------------
// Segment and section flags
// ---------------------------------------------------------------------

/// Segment flag bits, from `mach-o/loader.h`.
pub const SG_HIGHVM: u32 = 0x1;
pub const SG_FVMLIB: u32 = 0x2;
pub const SG_NORELOC: u32 = 0x4;
pub const SG_PROTECTED_VERSION_1: u32 = 0x8;
pub const SG_READ_ONLY: u32 = 0x10;

/// A segment's flags decoded into named bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SegmentFlags {
    pub high_vm: bool,
    pub fvmlib: bool,
    pub no_reloc: bool,
    pub protected_version_1: bool,
    pub read_only: bool,
}

pub fn decode_segment_flags(flags: u32) -> SegmentFlags {
    SegmentFlags {
        high_vm: flags & SG_HIGHVM != 0,
        fvmlib: flags & SG_FVMLIB != 0,
        no_reloc: flags & SG_NORELOC != 0,
        protected_version_1: flags & SG_PROTECTED_VERSION_1 != 0,
        read_only: flags & SG_READ_ONLY != 0,
    }
}

/// Section types: the low byte of a section's flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SectionType {
    Regular,
    Zerofill,
    CStringLiterals,
    FourByteLiterals,
    EightByteLiterals,
    LiteralPointers,
    NonLazySymbolPointers,
    LazySymbolPointers,
    SymbolStubs,
    ModInitFuncPointers,
    ModTermFuncPointers,
    Coalesced,
    GbZerofill,
    Interposing,
    SixteenByteLiterals,
    DtraceDof,
    LazyDylibSymbolPointers,
    ThreadLocalRegular,
    ThreadLocalZerofill,
    ThreadLocalVariables,
    ThreadLocalVariablePointers,
    ThreadLocalInitFunctionPointers,
    InitFuncOffsets,
    Unknown(u32),
}

pub fn section_type(flags: u32) -> SectionType {
    match flags & 0xff {
        0 => SectionType::Regular,
        1 => SectionType::Zerofill,
        2 => SectionType::CStringLiterals,
        3 => SectionType::FourByteLiterals,
        4 => SectionType::EightByteLiterals,
        5 => SectionType::LiteralPointers,
        6 => SectionType::NonLazySymbolPointers,
        7 => SectionType::LazySymbolPointers,
        8 => SectionType::SymbolStubs,
        9 => SectionType::ModInitFuncPointers,
        10 => SectionType::ModTermFuncPointers,
        11 => SectionType::Coalesced,
        12 => SectionType::GbZerofill,
        13 => SectionType::Interposing,
        14 => SectionType::SixteenByteLiterals,
        15 => SectionType::DtraceDof,
        16 => SectionType::LazyDylibSymbolPointers,
        17 => SectionType::ThreadLocalRegular,
        18 => SectionType::ThreadLocalZerofill,
        19 => SectionType::ThreadLocalVariables,
        20 => SectionType::ThreadLocalVariablePointers,
        21 => SectionType::ThreadLocalInitFunctionPointers,
        22 => SectionType::InitFuncOffsets,
        other => SectionType::Unknown(other),
    }
}

impl SectionType {
    /// Zerofill sections occupy no file bytes; the loader
    /// zero-fills them instead of copying.
    pub fn is_zerofill(self) -> bool {
        matches!(
            self,
            Self::Zerofill | Self::GbZerofill | Self::ThreadLocalZerofill
        )
    }

    pub fn is_thread_local(self) -> bool {
        matches!(
            self,
            Self::ThreadLocalRegular
                | Self::ThreadLocalZerofill
                | Self::ThreadLocalVariables
                | Self::ThreadLocalVariablePointers
                | Self::ThreadLocalInitFunctionPointers
        )
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Regular => "S_REGULAR",
            Self::Zerofill => "S_ZEROFILL",
            Self::CStringLiterals => "S_CSTRING_LITERALS",
            Self::FourByteLiterals => "S_4BYTE_LITERALS",
            Self::EightByteLiterals => "S_8BYTE_LITERALS",
            Self::LiteralPointers => "S_LITERAL_POINTERS",
            Self::NonLazySymbolPointers => "S_NON_LAZY_SYMBOL_POINTERS",
            Self::LazySymbolPointers => "S_LAZY_SYMBOL_POINTERS",
            Self::SymbolStubs => "S_SYMBOL_STUBS",
            Self::ModInitFuncPointers => "S_MOD_INIT_FUNC_POINTERS",
            Self::ModTermFuncPointers => "S_MOD_TERM_FUNC_POINTERS",
            Self::Coalesced => "S_COALESCED",
            Self::GbZerofill => "S_GB_ZEROFILL",
            Self::Interposing => "S_INTERPOSING",
            Self::SixteenByteLiterals => "S_16BYTE_LITERALS",
            Self::DtraceDof => "S_DTRACE_DOF",
            Self::LazyDylibSymbolPointers => "S_LAZY_DYLIB_SYMBOL_POINTERS",
            Self::ThreadLocalRegular => "S_THREAD_LOCAL_REGULAR",
            Self::ThreadLocalZerofill => "S_THREAD_LOCAL_ZEROFILL",
            Self::ThreadLocalVariables => "S_THREAD_LOCAL_VARIABLES",
            Self::ThreadLocalVariablePointers => "S_THREAD_LOCAL_VARIABLE_POINTERS",
            Self::ThreadLocalInitFunctionPointers => "S_THREAD_LOCAL_INIT_FUNCTION_POINTERS",
            Self::InitFuncOffsets => "S_INIT_FUNC_OFFSETS",
            Self::Unknown(_) => "unknown",
        }
    }
}

/// Section attribute bits (the high bits of a section's flags).
pub const S_ATTR_PURE_INSTRUCTIONS: u32 = 0x8000_0000;
pub const S_ATTR_NO_TOC: u32 = 0x4000_0000;
pub const S_ATTR_STRIP_STATIC_SYMS: u32 = 0x2000_0000;
pub const S_ATTR_NO_DEAD_STRIP: u32 = 0x1000_0000;
pub const S_ATTR_LIVE_SUPPORT: u32 = 0x0800_0000;
pub const S_ATTR_SELF_MODIFYING_CODE: u32 = 0x0400_0000;
pub const S_ATTR_DEBUG: u32 = 0x0200_0000;
pub const S_ATTR_SOME_INSTRUCTIONS: u32 = 0x0000_0400;
pub const S_ATTR_EXT_RELOC: u32 = 0x0000_0200;
pub const S_ATTR_LOC_RELOC: u32 = 0x0000_0100;

/// A section's attribute bits decoded into named flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SectionAttributes {
    pub pure_instructions: bool,
    pub no_toc: bool,
    pub strip_static_syms: bool,
    pub no_dead_strip: bool,
    pub live_support: bool,
    pub self_modifying_code: bool,
    pub debug: bool,
    pub some_instructions: bool,
    pub ext_reloc: bool,
    pub loc_reloc: bool,
}

impl SectionAttributes {
    /// The section holds code the loader may execute.
    pub fn has_instructions(self) -> bool {
        self.pure_instructions || self.some_instructions
    }
}

pub fn decode_section_attributes(flags: u32) -> SectionAttributes {
    SectionAttributes {
        pure_instructions: flags & S_ATTR_PURE_INSTRUCTIONS != 0,
        no_toc: flags & S_ATTR_NO_TOC != 0,
        strip_static_syms: flags & S_ATTR_STRIP_STATIC_SYMS != 0,
        no_dead_strip: flags & S_ATTR_NO_DEAD_STRIP != 0,
        live_support: flags & S_ATTR_LIVE_SUPPORT != 0,
        self_modifying_code: flags & S_ATTR_SELF_MODIFYING_CODE != 0,
        debug: flags & S_ATTR_DEBUG != 0,
        some_instructions: flags & S_ATTR_SOME_INSTRUCTIONS != 0,
        ext_reloc: flags & S_ATTR_EXT_RELOC != 0,
        loc_reloc: flags & S_ATTR_LOC_RELOC != 0,
    }
}

// ---------------------------------------------------------------------
// Export-trie statistics
// ---------------------------------------------------------------------

/// Shape of an export trie: node count, terminal (exported
/// symbol) count, deepest edge depth from the root, and the
/// total bytes of edge labels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ExportTrieStats {
    pub nodes: usize,
    pub terminals: usize,
    pub max_depth: usize,
    pub label_bytes: usize,
}

/// Walk the trie under `region` counting its shape, with the
/// same bounds and cycle caps as `walk_exports`. An empty
/// region is a trie with no nodes and counts as zeros.
pub fn export_trie_stats(data: &[u8], region: Region) -> Result<ExportTrieStats, MachOError> {
    if region.size == 0 {
        return Ok(ExportTrieStats::default());
    }
    let start = region.offset as usize;
    let end = start
        .checked_add(region.size as usize)
        .ok_or(MachOError::Oversized {
            field: "exports trie",
            value: region.offset as u64 + region.size as u64,
        })?;
    if end > data.len() {
        return Err(MachOError::InvalidOffset {
            field: "exports trie",
            offset: end as u64,
        });
    }
    let trie = &data[start..end];
    let mut stats = ExportTrieStats::default();
    let mut stack: Vec<(usize, usize)> = vec![(0, 0)];
    while let Some((node_off, depth)) = stack.pop() {
        stats.nodes += 1;
        if stats.nodes > 100_000 {
            return Err(MachOError::Oversized {
                field: "exports trie nodes",
                value: stats.nodes as u64,
            });
        }
        if depth > stats.max_depth {
            stats.max_depth = depth;
        }
        if node_off >= trie.len() {
            return Err(MachOError::InvalidOffset {
                field: "trie node",
                offset: node_off as u64,
            });
        }
        let mut pos = node_off;
        let terminal_size = read_uleb(trie, &mut pos)? as usize;
        let terminal_end = pos.checked_add(terminal_size).ok_or(MachOError::Oversized {
            field: "trie terminal",
            value: terminal_size as u64,
        })?;
        if terminal_end > trie.len() {
            return Err(MachOError::Truncated {
                expected: terminal_end,
                actual: trie.len(),
            });
        }
        if terminal_size > 0 {
            stats.terminals += 1;
        }
        pos = terminal_end;
        if pos >= trie.len() {
            return Err(MachOError::Truncated {
                expected: pos + 1,
                actual: trie.len(),
            });
        }
        let child_count = trie[pos] as usize;
        pos += 1;
        for _ in 0..child_count {
            let label_start = pos;
            while pos < trie.len() && trie[pos] != 0 {
                pos += 1;
            }
            if pos >= trie.len() {
                return Err(MachOError::Truncated {
                    expected: pos + 1,
                    actual: trie.len(),
                });
            }
            stats.label_bytes += pos - label_start;
            pos += 1;
            let child_off = read_uleb(trie, &mut pos)? as usize;
            if child_off >= trie.len() {
                return Err(MachOError::InvalidOffset {
                    field: "trie child node",
                    offset: child_off as u64,
                });
            }
            stack.push((child_off, depth + 1));
        }
    }
    Ok(stats)
}

// ---------------------------------------------------------------------
// Chained-fixups validation
// ---------------------------------------------------------------------

/// Known `dyld_chained_starts_in_segment.pointer_format`
/// values and their names, from `mach-o/fixup-chains.h`.
pub fn pointer_format_name(format: u16) -> Option<&'static str> {
    Some(match format {
        1 => "DYLD_CHAINED_PTR_ARM64E",
        2 => "DYLD_CHAINED_PTR_64",
        3 => "DYLD_CHAINED_PTR_32",
        4 => "DYLD_CHAINED_PTR_32_CACHE",
        5 => "DYLD_CHAINED_PTR_32_FIRMWARE",
        6 => "DYLD_CHAINED_PTR_64_OFFSET",
        7 => "DYLD_CHAINED_PTR_ARM64E_KERNEL",
        8 => "DYLD_CHAINED_PTR_64_KERNEL_CACHE",
        9 => "DYLD_CHAINED_PTR_ARM64E_USERLAND",
        10 => "DYLD_CHAINED_PTR_ARM64E_FIRMWARE",
        11 => "DYLD_CHAINED_PTR_X86_64_KERNEL_CACHE",
        12 => "DYLD_CHAINED_PTR_ARM64E_USERLAND24",
        13 => "DYLD_CHAINED_PTR_ARM64E_SHARED_CACHE",
        14 => "DYLD_CHAINED_PTR_ARM64E_SEGMENTED",
        _ => return None,
    })
}

/// Size of one chained pointer in `format`: 4 for the 32-bit
/// formats, 8 for the rest.
pub fn pointer_format_size(format: u16) -> Option<u32> {
    match format {
        3 | 4 | 5 => Some(4),
        1 | 2 | 6 | 7 | 8 | 9 | 10 | 11 | 12 | 13 | 14 => Some(8),
        _ => None,
    }
}

/// Whether rebase targets in `format` are offsets from the
/// image base (`true`) or absolute vmaddrs (`false`), for the
/// formats this runtime models. `None` for formats whose
/// target semantics are not modeled here.
pub fn rebase_target_is_offset(format: u16) -> Option<bool> {
    match format {
        // vmaddr targets
        1 | 2 | 10 => Some(false),
        // vm-offset targets
        6 | 7 | 9 | 12 | 13 => Some(true),
        _ => None,
    }
}

/// One `dyld_chained_starts_in_segment`: where each page's
/// fixup chain begins (`0xffff` = no fixups on the page,
/// `0x8000` = multi-page chain continued in the overflow
/// table this parser does not walk).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChainedSegmentStarts {
    pub size: u32,
    pub page_size: u16,
    pub pointer_format: u16,
    pub segment_offset: u64,
    pub max_valid_pointer: u32,
    pub page_starts: Vec<u16>,
}

impl ChainedSegmentStarts {
    /// Pages carrying at least one fixup chain.
    pub fn pages_with_fixups(&self) -> usize {
        self.page_starts
            .iter()
            .filter(|start| **start != 0xffff)
            .count()
    }
}

/// Parse and validate one `dyld_chained_starts_in_segment` at
/// `offset`: the declared size covers the header and page
/// starts, the page size is a power of two, and the pointer
/// format is a known `DYLD_CHAINED_PTR_*` value.
pub fn parse_chained_segment_starts(
    data: &[u8],
    offset: usize,
) -> Result<ChainedSegmentStarts, MachOError> {
    if offset + 22 > data.len() {
        return Err(MachOError::Truncated {
            expected: offset + 22,
            actual: data.len(),
        });
    }
    let size = u32_at(data, offset);
    let page_size = u16::from_le_bytes(data[offset + 4..offset + 6].try_into().unwrap());
    let pointer_format = u16::from_le_bytes(data[offset + 6..offset + 8].try_into().unwrap());
    let segment_offset = u64_at(data, offset + 8);
    let max_valid_pointer = u32_at(data, offset + 16);
    let page_count = u16::from_le_bytes(data[offset + 20..offset + 22].try_into().unwrap()) as usize;
    if pointer_format_name(pointer_format).is_none() {
        return Err(MachOError::InvalidCommandSize {
            cmd: LC_DYLD_CHAINED_FIXUPS,
            size: pointer_format as u32,
        });
    }
    if page_size == 0 || !page_size.is_power_of_two() {
        return Err(MachOError::InvalidCommandSize {
            cmd: LC_DYLD_CHAINED_FIXUPS,
            size: page_size as u32,
        });
    }
    let needed = 22 + page_count * 2;
    if (size as usize) < needed {
        return Err(MachOError::InvalidCommandSize {
            cmd: LC_DYLD_CHAINED_FIXUPS,
            size,
        });
    }
    if offset + needed > data.len() {
        return Err(MachOError::Truncated {
            expected: offset + needed,
            actual: data.len(),
        });
    }
    let mut page_starts = Vec::with_capacity(page_count);
    for i in 0..page_count {
        let at = offset + 22 + i * 2;
        page_starts.push(u16::from_le_bytes(data[at..at + 2].try_into().unwrap()));
    }
    Ok(ChainedSegmentStarts {
        size,
        page_size,
        pointer_format,
        segment_offset,
        max_valid_pointer,
        page_starts,
    })
}

/// The result of validating one `LC_DYLD_CHAINED_FIXUPS`
/// payload end to end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChainedFixupsValidation {
    pub header: ChainedFixupsHeader,
    /// One entry per segment; `None` where the segment has no
    /// fixups (offset 0 in the starts table).
    pub segments: Vec<Option<ChainedSegmentStarts>>,
    pub import_count: usize,
    pub weak_import_count: usize,
    /// True when `symbols_format` is 1 (zlib): import name
    /// bounds were checked, the names themselves were not read.
    pub symbols_compressed: bool,
}

/// Validate a chained-fixups payload: header version, starts
/// table and every segment-starts entry inside the region,
/// import table bounds for the declared format, and every
/// import's name offset inside the symbol pool (when the pool
/// is uncompressed).
pub fn validate_chained_fixups(
    data: &[u8],
    region: DataRegion,
) -> Result<ChainedFixupsValidation, MachOError> {
    let bytes = region_bytes(data, region, "chained fixups")?;
    let base = region.dataoff as usize;
    let header = parse_chained_fixups_header(data, base)?;
    let region_size = region.datasize as usize;

    if header.symbols_format > 1 {
        return Err(MachOError::InvalidCommandSize {
            cmd: LC_DYLD_CHAINED_FIXUPS,
            size: header.symbols_format,
        });
    }
    let symbols_compressed = header.symbols_format == 1;

    // Starts table and per-segment entries.
    let starts_at = header.starts_offset as usize;
    if starts_at >= region_size {
        return Err(MachOError::InvalidOffset {
            field: "chained starts",
            offset: starts_at as u64,
        });
    }
    let starts = parse_chained_starts(data, base + starts_at)?;
    let mut segments = Vec::with_capacity(starts.seg_offsets.len());
    for seg_off in &starts.seg_offsets {
        if *seg_off == 0 {
            segments.push(None);
            continue;
        }
        let at = starts_at + *seg_off as usize;
        if at >= region_size {
            return Err(MachOError::InvalidOffset {
                field: "chained segment starts",
                offset: at as u64,
            });
        }
        segments.push(Some(parse_chained_segment_starts(data, base + at)?));
    }

    // Import table bounds and name offsets.
    let entry_size = match header.imports_format {
        1 => 4usize,
        2 => 8usize,
        3 => 16usize,
        other => {
            return Err(MachOError::InvalidCommandSize {
                cmd: LC_DYLD_CHAINED_FIXUPS,
                size: other,
            })
        }
    };
    let count = header.imports_count as usize;
    if count > MAX_CHAINED_IMPORTS {
        return Err(MachOError::Oversized {
            field: "chained imports",
            value: count as u64,
        });
    }
    let imports_end = (header.imports_offset as usize)
        .checked_add(count * entry_size)
        .ok_or(MachOError::Oversized {
            field: "chained imports",
            value: count as u64,
        })?;
    if imports_end > region_size {
        return Err(MachOError::InvalidOffset {
            field: "chained imports",
            offset: imports_end as u64,
        });
    }
    let symbols_at = header.symbols_offset as usize;
    if count > 0 && symbols_at >= region_size {
        return Err(MachOError::InvalidOffset {
            field: "chained symbols",
            offset: symbols_at as u64,
        });
    }
    let mut weak_import_count = 0usize;
    for i in 0..count {
        let at = header.imports_offset as usize + i * entry_size;
        let (weak, name_offset) = if header.imports_format == 3 {
            let v = u64_at(bytes, at);
            ((v >> 16) & 1 != 0, ((v >> 32) & 0xffff_ffff) as usize)
        } else {
            let v = u32_at(bytes, at);
            ((v >> 8) & 1 != 0, ((v >> 9) & 0x7f_ffff) as usize)
        };
        if weak {
            weak_import_count += 1;
        }
        let name_at = symbols_at.checked_add(name_offset).ok_or(MachOError::Oversized {
            field: "chained import name",
            value: name_offset as u64,
        })?;
        if name_at >= region_size {
            return Err(MachOError::InvalidOffset {
                field: "chained import name",
                offset: name_at as u64,
            });
        }
        if !symbols_compressed && !bytes[name_at..].contains(&0) {
            return Err(MachOError::InvalidString {
                field: "chained import name",
            });
        }
    }

    Ok(ChainedFixupsValidation {
        header,
        segments,
        import_count: count,
        weak_import_count,
        symbols_compressed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::round2::find_chained_fixups;
    use crate::{MH_EXECUTE, MH_MAGIC_64, CPU_SUBTYPE_ARM64_ALL, CPU_TYPE_ARM64};

    fn push_u32(buf: &mut Vec<u8>, v: u32) {
        buf.extend_from_slice(&v.to_le_bytes());
    }

    fn push_u64(buf: &mut Vec<u8>, v: u64) {
        buf.extend_from_slice(&v.to_le_bytes());
    }

    fn push_uleb(buf: &mut Vec<u8>, mut v: u64) {
        loop {
            let mut b = (v & 0x7f) as u8;
            v >>= 7;
            if v != 0 {
                b |= 0x80;
            }
            buf.push(b);
            if v == 0 {
                return;
            }
        }
    }

    fn push_cstr(buf: &mut Vec<u8>, s: &str) {
        buf.extend_from_slice(s.as_bytes());
        buf.push(0);
    }

    fn macho_with_commands(extra: &[&[u8]], tail: &[u8]) -> Vec<u8> {
        let sizeofcmds: u32 = extra.iter().map(|cmd| cmd.len() as u32).sum();
        let mut buf = Vec::new();
        push_u32(&mut buf, MH_MAGIC_64);
        push_u32(&mut buf, CPU_TYPE_ARM64);
        push_u32(&mut buf, CPU_SUBTYPE_ARM64_ALL);
        push_u32(&mut buf, MH_EXECUTE);
        push_u32(&mut buf, extra.len() as u32);
        push_u32(&mut buf, sizeofcmds);
        push_u32(&mut buf, 0);
        push_u32(&mut buf, 0);
        for cmd in extra {
            buf.extend_from_slice(cmd);
        }
        buf.extend_from_slice(tail);
        buf
    }

    fn linkedit_cmd(cmd: u32, dataoff: u32, datasize: u32) -> Vec<u8> {
        let mut out = Vec::new();
        push_u32(&mut out, cmd);
        push_u32(&mut out, 16);
        push_u32(&mut out, dataoff);
        push_u32(&mut out, datasize);
        out
    }

    #[test]
    fn function_starts_decode_deltas_and_locate() {
        let mut payload = Vec::new();
        for delta in [0x100u64, 0x40, 0x80, 0x20] {
            push_uleb(&mut payload, delta);
        }
        payload.push(0); // terminator
        payload.extend_from_slice(&[0xff, 0xff]); // padding, ignored
        let offsets = decode_function_starts(&payload).expect("decodes");
        assert_eq!(offsets, vec![0x100, 0x140, 0x1c0, 0x1e0]);

        let cmd = linkedit_cmd(LC_FUNCTION_STARTS, 48, payload.len() as u32);
        let data = macho_with_commands(&[&cmd], &payload);
        let starts = find_function_starts(&data, 0x1_0000_0000)
            .expect("scan runs")
            .expect("starts present");
        assert_eq!(
            starts,
            vec![0x1_0000_0100, 0x1_0000_0140, 0x1_0000_01c0, 0x1_0000_01e0]
        );
        assert_eq!(function_containing(&starts, 0x1_0000_0150), Some(0x1_0000_0140));
        assert_eq!(function_containing(&starts, 0x1_0000_01e0), Some(0x1_0000_01e0));
        assert_eq!(function_containing(&starts, 0x1_0000_00ff), None);
    }

    #[test]
    fn function_starts_reject_truncated_and_overflowing() {
        // A lone continuation byte never terminates.
        assert!(decode_function_starts(&[0x80]).is_err());
        // Deltas that overflow u64 are refused, not wrapped.
        let mut payload = Vec::new();
        push_uleb(&mut payload, u64::MAX - 4);
        push_uleb(&mut payload, 16);
        assert!(decode_function_starts(&payload).is_err());
        // Empty payload decodes to no starts.
        assert_eq!(decode_function_starts(&[]).unwrap(), Vec::<u64>::new());
        // Region past the end of file is refused.
        let cmd = linkedit_cmd(LC_FUNCTION_STARTS, 48, 0x1000);
        let data = macho_with_commands(&[&cmd], &[]);
        assert!(find_function_starts(&data, 0).is_err());
    }

    #[test]
    fn data_in_code_parses_and_looks_up() {
        let mut payload = Vec::new();
        // Jump table of 16-bit entries at 0x200, 16 bytes.
        push_u32(&mut payload, 0x200);
        payload.extend_from_slice(&16u16.to_le_bytes());
        payload.extend_from_slice(&3u16.to_le_bytes());
        // Plain data at 0x300, 8 bytes.
        push_u32(&mut payload, 0x300);
        payload.extend_from_slice(&8u16.to_le_bytes());
        payload.extend_from_slice(&1u16.to_le_bytes());
        let entries = parse_data_in_code(&payload).expect("parses");
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].kind, DataInCodeKind::JumpTable16);
        assert_eq!(entries[0].jump_entry_count(), Some(8));
        assert_eq!(entries[1].jump_entry_count(), None);
        assert_eq!(data_in_code_at(&entries, 0x20f).map(|e| e.offset), Some(0x200));
        assert_eq!(data_in_code_at(&entries, 0x210), None);
        assert_eq!(data_in_code_at(&entries, 0x300).map(|e| e.offset), Some(0x300));
        // A trailing partial entry is refused.
        payload.push(0);
        assert!(parse_data_in_code(&payload).is_err());
    }

    #[test]
    fn build_version_parses_tools_and_gates_os() {
        let mut cmd = Vec::new();
        push_u32(&mut cmd, crate::LC_BUILD_VERSION);
        push_u32(&mut cmd, 8 + 16 + 16);
        push_u32(&mut cmd, PLATFORM_IOS);
        push_u32(&mut cmd, encode_version(15, 0, 0));
        push_u32(&mut cmd, encode_version(18, 2, 0));
        push_u32(&mut cmd, 2);
        push_u32(&mut cmd, TOOL_CLANG);
        push_u32(&mut cmd, encode_version(16, 0, 0));
        push_u32(&mut cmd, TOOL_LD);
        push_u32(&mut cmd, encode_version(1015, 7, 0));
        let data = macho_with_commands(&[&cmd], &[]);
        let build = find_build_version(&data)
            .expect("scan runs")
            .expect("build version present");
        assert!(build.is_ios_family());
        assert_eq!(build.min_os(), (15, 0, 0));
        assert_eq!(build.sdk_version(), (18, 2, 0));
        assert_eq!(build.tool_version(TOOL_CLANG), Some((16, 0, 0)));
        assert_eq!(build.tool_version(TOOL_SWIFT), None);
        assert!(build.supports_os((15, 0, 0)));
        assert!(build.supports_os((17, 4, 1)));
        assert!(!build.supports_os((14, 7, 0)));
        assert_eq!(platform_name(PLATFORM_IOS), Some("iOS"));
        assert_eq!(platform_name(999), None);
        assert_eq!(tool_name(TOOL_LLD), Some("lld"));
        // A command claiming more tools than it holds is refused.
        let mut bad = cmd.clone();
        bad[20] = 9; // ntools low byte
        let data = macho_with_commands(&[&bad], &[]);
        assert!(find_build_version(&data).is_err());
    }

    #[test]
    fn version_min_and_source_version_decode() {
        let mut min_cmd = Vec::new();
        push_u32(&mut min_cmd, LC_VERSION_MIN_IPHONEOS);
        push_u32(&mut min_cmd, 16);
        push_u32(&mut min_cmd, encode_version(13, 5, 0));
        push_u32(&mut min_cmd, encode_version(16, 4, 0));
        let mut src_cmd = Vec::new();
        push_u32(&mut src_cmd, LC_SOURCE_VERSION);
        push_u32(&mut src_cmd, 16);
        push_u64(&mut src_cmd, (1234u64 << 40) | (56 << 30) | (7 << 20) | (8 << 10) | 9);
        let data = macho_with_commands(&[&min_cmd, &src_cmd], &[]);
        let mins = version_min_commands(&data).expect("scan runs");
        assert_eq!(mins.len(), 1);
        assert_eq!(mins[0].version, (13, 5, 0));
        assert_eq!(mins[0].platform_name(), Some("iOS"));
        assert_eq!(
            find_source_version(&data).expect("scan runs"),
            Some([1234, 56, 7, 8, 9])
        );
        assert_eq!(decode_version(encode_version(18, 2, 1)), (18, 2, 1));
    }

    #[test]
    fn linker_options_parse_and_refuse_unterminated() {
        let mut cmd = Vec::new();
        push_u32(&mut cmd, LC_LINKER_OPTION);
        let mut body = Vec::new();
        push_u32(&mut body, 2);
        push_cstr(&mut body, "-framework");
        push_cstr(&mut body, "Metal");
        while (8 + body.len()) % 8 != 0 {
            body.push(0);
        }
        push_u32(&mut cmd, (8 + body.len()) as u32);
        cmd.extend_from_slice(&body);
        let data = macho_with_commands(&[&cmd], &[]);
        assert_eq!(
            find_linker_options(&data).expect("scan runs"),
            vec!["-framework".to_string(), "Metal".to_string()]
        );
        // Count says 3 but only two strings are present.
        let mut bad = cmd.clone();
        bad[8] = 3;
        let data = macho_with_commands(&[&bad], &[]);
        assert!(find_linker_options(&data).is_err());
    }

    #[test]
    fn code_sign_drs_validates_magic_and_length() {
        let mut blob = Vec::new();
        blob.extend_from_slice(&CSMAGIC_REQUIREMENT.to_be_bytes());
        blob.extend_from_slice(&16u32.to_be_bytes());
        blob.extend_from_slice(&[0u8; 8]);
        let cmd = linkedit_cmd(LC_DYLIB_CODE_SIGN_DRS, 48, blob.len() as u32);
        let data = macho_with_commands(&[&cmd], &blob);
        let drs = find_dylib_code_sign_drs(&data)
            .expect("scan runs")
            .expect("drs present");
        assert_eq!(drs.blob_length, 16);
        // Wrong magic is refused.
        let mut bad = blob.clone();
        bad[3] = 0x01;
        let data = macho_with_commands(&[&cmd], &bad);
        assert!(find_dylib_code_sign_drs(&data).is_err());
        // A length past the region is refused.
        let mut bad = blob.clone();
        bad[7] = 0x40;
        let data = macho_with_commands(&[&cmd], &bad);
        assert!(find_dylib_code_sign_drs(&data).is_err());
    }

    #[test]
    fn notes_parse_owner_and_validate_range() {
        let payload = b"note-bytes";
        let mut cmd = Vec::new();
        push_u32(&mut cmd, LC_NOTE);
        push_u32(&mut cmd, 40);
        let mut owner = [0u8; 16];
        owner[..8].copy_from_slice(b"__LINKER");
        cmd.extend_from_slice(&owner);
        push_u64(&mut cmd, 72); // 32 header + 40 cmd
        push_u64(&mut cmd, payload.len() as u64);
        let data = macho_with_commands(&[&cmd], payload);
        let notes = find_notes(&data).expect("scan runs");
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].owner, "__LINKER");
        assert_eq!(notes[0].size, payload.len() as u64);
        // A range past the end of file is refused.
        let mut bad = cmd.clone();
        bad[32] = 0xff;
        bad[33] = 0xff;
        let data = macho_with_commands(&[&bad], payload);
        assert!(find_notes(&data).is_err());
    }

    #[test]
    fn segment_and_section_flags_decode() {
        let seg = decode_segment_flags(SG_READ_ONLY | SG_NORELOC);
        assert!(seg.read_only && seg.no_reloc);
        assert!(!seg.high_vm && !seg.fvmlib && !seg.protected_version_1);

        let text_flags = 0x8000_0400; // S_REGULAR | PURE | SOME instructions
        assert_eq!(section_type(text_flags), SectionType::Regular);
        let attrs = decode_section_attributes(text_flags);
        assert!(attrs.pure_instructions && attrs.some_instructions);
        assert!(attrs.has_instructions());
        assert!(!attrs.debug);

        let bss = section_type(1 | 0x1000_0000);
        assert_eq!(bss, SectionType::Zerofill);
        assert!(bss.is_zerofill());
        assert!(section_type(19).is_thread_local());
        assert_eq!(section_type(19).name(), "S_THREAD_LOCAL_VARIABLES");
        assert_eq!(section_type(0x7f), SectionType::Unknown(0x7f));
    }

    fn two_symbol_trie() -> Vec<u8> {
        // Same shape as round 2's fixture: root -> "_answer"
        // (terminal) -> "42" (terminal).
        let mut trie = Vec::new();
        trie.push(0);
        trie.push(1);
        push_cstr(&mut trie, "_answer");
        push_uleb(&mut trie, 11);
        let mut term = Vec::new();
        push_uleb(&mut term, 0);
        push_uleb(&mut term, 0x1000);
        push_uleb(&mut trie, term.len() as u64);
        trie.extend_from_slice(&term);
        trie.push(1);
        push_cstr(&mut trie, "42");
        push_uleb(&mut trie, 20);
        let mut term2 = Vec::new();
        push_uleb(&mut term2, 0);
        push_uleb(&mut term2, 0x1042);
        push_uleb(&mut trie, term2.len() as u64);
        trie.extend_from_slice(&term2);
        trie.push(0);
        trie
    }

    #[test]
    fn export_trie_stats_counts_shape() {
        let trie = two_symbol_trie();
        let region = Region {
            offset: 0,
            size: trie.len() as u32,
        };
        let stats = export_trie_stats(&trie, region.clone()).expect("stats run");
        assert_eq!(stats.nodes, 3);
        assert_eq!(stats.terminals, 2);
        assert_eq!(stats.max_depth, 2);
        assert_eq!(stats.label_bytes, 9);
        // An empty region is a trie with no nodes.
        let empty = export_trie_stats(
            &trie,
            Region {
                offset: 0,
                size: 0,
            },
        )
        .expect("stats run");
        assert_eq!(empty, ExportTrieStats::default());
        // A child pointing outside the region is refused.
        let mut bad = trie.clone();
        bad[9] = 0x7f;
        assert!(export_trie_stats(&bad, region).is_err());
    }

    #[test]
    fn export_trie_stats_deep_prefix_chain() {
        // A chain of single-child nodes: "a" -> "b" -> "c" -> "d",
        // terminal only at the end.
        let mut trie = Vec::new();
        // Node offsets computed by hand: each non-terminal node
        // is [0, 1, label, 0, child_off].
        let labels = ["a", "b", "c", "d"];
        let node_size = 5usize; // term(1) count(1) label(2) off(1)
        for (i, label) in labels.iter().enumerate() {
            trie.push(0); // terminal size
            trie.push(1); // one child
            push_cstr(&mut trie, label);
            push_uleb(&mut trie, ((i + 1) * node_size) as u64);
        }
        // Final node: terminal (flags 0, addr 0x42), no children.
        let mut term = Vec::new();
        push_uleb(&mut term, 0);
        push_uleb(&mut term, 0x42);
        push_uleb(&mut trie, term.len() as u64);
        trie.extend_from_slice(&term);
        trie.push(0);
        let region = Region {
            offset: 0,
            size: trie.len() as u32,
        };
        let stats = export_trie_stats(&trie, region).expect("stats run");
        assert_eq!(stats.nodes, 5);
        assert_eq!(stats.terminals, 1);
        assert_eq!(stats.max_depth, 4);
        assert_eq!(stats.label_bytes, 4);
    }

    fn chained_blob() -> Vec<u8> {
        // header(28) | starts_in_image | starts_in_segment |
        // imports(2 x 4) | symbols "_foo\0_bar\0"
        let mut blob = Vec::new();
        let starts_offset = 28u32;
        // starts_in_image: seg_count 2, offsets [0, 12]
        let mut starts = Vec::new();
        push_u32(&mut starts, 2);
        push_u32(&mut starts, 0);
        push_u32(&mut starts, 12);
        // starts_in_segment: size 24, page 0x4000, format 6
        // (64_OFFSET), seg offset 0x4000, max_valid 0, 1 page
        // starting at 0.
        let mut seg = Vec::new();
        push_u32(&mut seg, 24);
        seg.extend_from_slice(&0x4000u16.to_le_bytes());
        seg.extend_from_slice(&6u16.to_le_bytes());
        push_u64(&mut seg, 0x4000);
        push_u32(&mut seg, 0);
        seg.extend_from_slice(&1u16.to_le_bytes());
        seg.extend_from_slice(&0u16.to_le_bytes());
        let imports_offset = starts_offset + starts.len() as u32 + seg.len() as u32;
        let symbols_offset = imports_offset + 8;
        push_u32(&mut blob, 1); // version
        push_u32(&mut blob, starts_offset);
        push_u32(&mut blob, imports_offset);
        push_u32(&mut blob, symbols_offset);
        push_u32(&mut blob, 2); // imports_count
        push_u32(&mut blob, 1); // imports_format
        push_u32(&mut blob, 0); // symbols_format
        blob.extend_from_slice(&starts);
        blob.extend_from_slice(&seg);
        // import 0: lib 1, strong, name "_foo" at 0
        push_u32(&mut blob, 1 | (0 << 9));
        // import 1: lib 2, weak, name "_bar" at 5
        push_u32(&mut blob, 2 | (1 << 8) | (5 << 9));
        blob.extend_from_slice(b"_foo\0_bar\0");
        blob
    }

    #[test]
    fn chained_validation_accepts_well_formed_payload() {
        let blob = chained_blob();
        let cmd = linkedit_cmd(LC_DYLD_CHAINED_FIXUPS, 48, blob.len() as u32);
        let data = macho_with_commands(&[&cmd], &blob);
        let region = find_chained_fixups(&data)
            .expect("scan runs")
            .expect("fixups present");
        let report = validate_chained_fixups(&data, region).expect("validates");
        assert_eq!(report.import_count, 2);
        assert_eq!(report.weak_import_count, 1);
        assert!(!report.symbols_compressed);
        assert_eq!(report.segments.len(), 2);
        assert!(report.segments[0].is_none());
        let seg = report.segments[1].as_ref().expect("segment starts");
        assert_eq!(seg.pointer_format, 6);
        assert_eq!(seg.pages_with_fixups(), 1);
        assert_eq!(pointer_format_name(6), Some("DYLD_CHAINED_PTR_64_OFFSET"));
        assert_eq!(pointer_format_name(1), Some("DYLD_CHAINED_PTR_ARM64E"));
        assert_eq!(pointer_format_size(3), Some(4));
        assert_eq!(rebase_target_is_offset(6), Some(true));
        assert_eq!(rebase_target_is_offset(1), Some(false));
        assert_eq!(rebase_target_is_offset(3), None);
    }

    #[test]
    fn chained_validation_rejects_bad_format_and_names() {
        let blob = chained_blob();
        let cmd = linkedit_cmd(LC_DYLD_CHAINED_FIXUPS, 48, blob.len() as u32);
        // Unknown pointer format (99) in the segment starts:
        // header 28 + starts 12 + seg header offset 6.
        let mut bad = blob.clone();
        bad[28 + 12 + 6] = 99;
        let data = macho_with_commands(&[&cmd], &bad);
        let region = find_chained_fixups(&data).unwrap().unwrap();
        assert!(validate_chained_fixups(&data, region).is_err());
        // Non-power-of-two page size.
        let mut bad = blob.clone();
        bad[28 + 12 + 4] = 0x03;
        let data = macho_with_commands(&[&cmd], &bad);
        let region = find_chained_fixups(&data).unwrap().unwrap();
        assert!(validate_chained_fixups(&data, region).is_err());
        // Import name offset past the symbol pool.
        let mut bad = blob.clone();
        let imports_at = 28 + 12 + 24;
        bad[imports_at + 4] = 0xff;
        bad[imports_at + 5] = 0xff;
        let data = macho_with_commands(&[&cmd], &bad);
        let region = find_chained_fixups(&data).unwrap().unwrap();
        assert!(validate_chained_fixups(&data, region).is_err());
        // Truncated payload.
        let data = macho_with_commands(&[&cmd], &blob[..20]);
        let region = find_chained_fixups(&data).unwrap().unwrap();
        assert!(validate_chained_fixups(&data, region).is_err());
    }

    #[test]
    fn truncated_inputs_error_instead_of_panicking() {
        // Every decoder over a two-byte file errors cleanly.
        let tiny = [0u8; 2];
        assert!(find_function_starts(&tiny, 0).is_err());
        assert!(find_build_version(&tiny).is_err());
        assert!(find_linker_options(&tiny).is_err());
        assert!(find_notes(&tiny).is_err());
        assert!(version_min_commands(&tiny).is_err());
        assert!(parse_chained_segment_starts(&tiny, 0).is_err());
        assert!(decode_function_starts(&[0xff; 12]).is_err());
    }
}
