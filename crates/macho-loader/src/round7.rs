//! Mach-O loader round 7: symbol-table (`nlist_64`) parsing
//! with stab debug entries, and deployment-target validation
//! over `LC_BUILD_VERSION` (with the legacy `LC_VERSION_MIN_*`
//! fallback).
//!
//! The parser records where `LC_SYMTAB` points but never reads
//! the entries. `parse_symbol_table7` reads them: every
//! `nlist_64` record is bounds-checked against the file (the
//! symbol range itself, the string table, and each name's
//! NUL terminator), classified by its `n_type` field (stab
//! debug entries first, then the `N_TYPE` kinds), and
//! validated against the image's section count. Indirect
//! symbols resolve their aliased name through `n_value`'s
//! string-table index, the way `nlist(5)` defines it.
//!
//! `assess_deployment7` answers whether an image may load on
//! a given runtime deployment target. It reads
//! `LC_BUILD_VERSION` when present and falls back to
//! `LC_VERSION_MIN_*` for older toolchains, then collects
//! every violation (unknown or mismatched platform, a
//! minimum OS newer than the runtime, an SDK older than the
//! minimum OS, zero versions) and every warning (built with
//! a newer SDK, a deployment target below the runtime
//! floor, unknown or duplicate tool entries). Nothing here
//! executes guest code.

use crate::LoaderError;
use macho_parser::round3::{
    decode_version, find_build_version, platform_name, tool_name, version_min_commands,
    BuildVersion, LC_VERSION_MIN_IPHONEOS, LC_VERSION_MIN_MACOSX, LC_VERSION_MIN_TVOS,
    LC_VERSION_MIN_WATCHOS, PLATFORM_IOS, PLATFORM_MACOS, PLATFORM_TVOS, PLATFORM_WATCHOS,
};
use macho_parser::MachOImage;
use std::collections::HashSet;

// ---------------------------------------------------------------------
// nlist_64 symbol table
// ---------------------------------------------------------------------

/// `n_type` mask for stab debug entries (`N_STAB`).
pub const N_STAB7: u8 = 0xe0;
/// `n_type` mask for the symbol kind (`N_TYPE`).
pub const N_TYPE7: u8 = 0x0e;
/// External symbol bit (`N_EXT`).
pub const N_EXT7: u8 = 0x01;
/// Private-external bit (`N_PEXT`).
pub const N_PEXT7: u8 = 0x10;

pub const N_UNDF7: u8 = 0x00;
pub const N_ABS7: u8 = 0x02;
pub const N_SECT7: u8 = 0x0e;
pub const N_PBUD7: u8 = 0x0c;
pub const N_INDR7: u8 = 0x0a;

/// `n_desc` bits, from `mach-o/nlist.h`.
pub const N_DESC_REFERENCE_TYPE7: u16 = 0x000f;
pub const N_DESC_REFERENCED_DYNAMICALLY7: u16 = 0x0010;
pub const N_DESC_DISCARDED7: u16 = 0x0020;
pub const N_DESC_WEAK_REF7: u16 = 0x0040;
pub const N_DESC_WEAK_DEF7: u16 = 0x0080;
pub const N_DESC_THUMB7: u16 = 0x0008;

/// One stab debug-entry kind, named by its `n_type` value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StabKind7 {
    GlobalSymbol,
    FunctionName,
    Function,
    StaticSymbol,
    LocalCommonSymbol,
    BeginSymbol,
    Ast,
    Options,
    RegisterSymbol,
    SourceLine,
    EndSymbol,
    StructureSymbol,
    SourceFile,
    ObjectFile,
    LocalSymbol,
    BeginInclude,
    SourceFile2,
    Parameters,
    Version,
    OptimizationLevel,
    ParameterSymbol,
    EndInclude,
    Entry,
    LeftBrace,
    Exclude,
    RightBrace,
    BeginCommon,
    EndCommon,
    EndCommonLocal,
    Length,
    /// A stab value this table does not name; the raw byte
    /// is kept so nothing is silently reclassified.
    Unknown(u8),
}

impl StabKind7 {
    pub fn from_n_type(n_type: u8) -> Self {
        match n_type {
            0x20 => Self::GlobalSymbol,
            0x22 => Self::FunctionName,
            0x24 => Self::Function,
            0x26 => Self::StaticSymbol,
            0x28 => Self::LocalCommonSymbol,
            0x2e => Self::BeginSymbol,
            0x32 => Self::Ast,
            0x3c => Self::Options,
            0x40 => Self::RegisterSymbol,
            0x44 => Self::SourceLine,
            0x4e => Self::EndSymbol,
            0x60 => Self::StructureSymbol,
            0x64 => Self::SourceFile,
            0x66 => Self::ObjectFile,
            0x80 => Self::LocalSymbol,
            0x82 => Self::BeginInclude,
            0x84 => Self::SourceFile2,
            0x86 => Self::Parameters,
            0x88 => Self::Version,
            0x8a => Self::OptimizationLevel,
            0xa0 => Self::ParameterSymbol,
            0xa2 => Self::EndInclude,
            0xa4 => Self::Entry,
            0xc0 => Self::LeftBrace,
            0xc2 => Self::Exclude,
            0xe0 => Self::RightBrace,
            0xe2 => Self::BeginCommon,
            0xe4 => Self::EndCommon,
            0xe8 => Self::EndCommonLocal,
            0xfe => Self::Length,
            other => Self::Unknown(other),
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            Self::GlobalSymbol => "N_GSYM",
            Self::FunctionName => "N_FNAME",
            Self::Function => "N_FUN",
            Self::StaticSymbol => "N_STSYM",
            Self::LocalCommonSymbol => "N_LCSYM",
            Self::BeginSymbol => "N_BNSYM",
            Self::Ast => "N_AST",
            Self::Options => "N_OPT",
            Self::RegisterSymbol => "N_RSYM",
            Self::SourceLine => "N_SLINE",
            Self::EndSymbol => "N_ENSYM",
            Self::StructureSymbol => "N_SSYM",
            Self::SourceFile => "N_SO",
            Self::ObjectFile => "N_OSO",
            Self::LocalSymbol => "N_LSYM",
            Self::BeginInclude => "N_BINCL",
            Self::SourceFile2 => "N_SOL",
            Self::Parameters => "N_PARAMS",
            Self::Version => "N_VERSION",
            Self::OptimizationLevel => "N_OLEVEL",
            Self::ParameterSymbol => "N_PSYM",
            Self::EndInclude => "N_EINCL",
            Self::Entry => "N_ENTRY",
            Self::LeftBrace => "N_LBRAC",
            Self::Exclude => "N_EXCL",
            Self::RightBrace => "N_RBRAC",
            Self::BeginCommon => "N_BCOMM",
            Self::EndCommon => "N_ECOMM",
            Self::EndCommonLocal => "N_ECOML",
            Self::Length => "N_LENG",
            Self::Unknown(_) => "N_STAB?",
        }
    }
}

/// The kind of one symbol-table entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SymbolKind7 {
    Undefined,
    Absolute,
    Section,
    PreboundUndefined,
    Indirect,
    Stab(StabKind7),
}

impl SymbolKind7 {
    /// A defined symbol carries its own value; undefined,
    /// prebound, and indirect entries name a symbol defined
    /// elsewhere. Stab entries are debug records, not
    /// definitions.
    pub fn is_defined(&self) -> bool {
        matches!(self, Self::Absolute | Self::Section)
    }
}

/// One parsed `nlist_64` record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolEntry7 {
    pub index: usize,
    pub name: String,
    pub kind: SymbolKind7,
    pub external: bool,
    pub private_external: bool,
    /// 1-based section index for `N_SECT` entries.
    pub section_index: Option<u8>,
    pub desc: u16,
    pub value: u64,
    /// For `N_INDR`: the aliased symbol's name, resolved
    /// through the string table.
    pub indirect_name: Option<String>,
}

impl SymbolEntry7 {
    pub fn reference_type(&self) -> u16 {
        self.desc & N_DESC_REFERENCE_TYPE7
    }

    pub fn weak_definition(&self) -> bool {
        self.desc & N_DESC_WEAK_DEF7 != 0
    }

    pub fn weak_reference(&self) -> bool {
        self.desc & N_DESC_WEAK_REF7 != 0
    }

    pub fn referenced_dynamically(&self) -> bool {
        self.desc & N_DESC_REFERENCED_DYNAMICALLY7 != 0
    }

    pub fn discarded(&self) -> bool {
        self.desc & N_DESC_DISCARDED7 != 0
    }

    pub fn thumb(&self) -> bool {
        self.desc & N_DESC_THUMB7 != 0
    }

    pub fn is_stab(&self) -> bool {
        matches!(self.kind, SymbolKind7::Stab(_))
    }
}

/// A parsed symbol table.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SymbolTable7 {
    /// False when the image carries no `LC_SYMTAB`.
    pub present: bool,
    pub entries: Vec<SymbolEntry7>,
}

impl SymbolTable7 {
    /// The first entry with `name` (stab entries included;
    /// use `lookup_defined7` for linkable symbols).
    pub fn lookup7(&self, name: &str) -> Option<&SymbolEntry7> {
        self.entries.iter().find(|e| e.name == name)
    }

    /// The first defined, non-stab entry with `name`.
    pub fn lookup_defined7(&self, name: &str) -> Option<&SymbolEntry7> {
        self.entries
            .iter()
            .find(|e| e.name == name && e.kind.is_defined())
    }

    pub fn defined_external7(&self) -> Vec<&SymbolEntry7> {
        self.entries
            .iter()
            .filter(|e| e.external && e.kind.is_defined())
            .collect()
    }

    pub fn undefined_external7(&self) -> Vec<&SymbolEntry7> {
        self.entries
            .iter()
            .filter(|e| {
                e.external
                    && matches!(
                        e.kind,
                        SymbolKind7::Undefined | SymbolKind7::PreboundUndefined
                    )
            })
            .collect()
    }

    pub fn stab_entries7(&self) -> Vec<&SymbolEntry7> {
        self.entries.iter().filter(|e| e.is_stab()).collect()
    }

    pub fn defined_count7(&self) -> usize {
        self.entries.iter().filter(|e| e.kind.is_defined()).count()
    }

    pub fn stab_count7(&self) -> usize {
        self.entries.iter().filter(|e| e.is_stab()).count()
    }

    /// Names defined more than once (excluding stab
    /// records, which legitimately repeat): a link-time
    /// duplicate-definition signal.
    pub fn duplicate_definitions7(&self) -> Vec<String> {
        let mut seen: HashSet<&str> = HashSet::new();
        let mut duplicates: Vec<String> = Vec::new();
        for entry in self.entries.iter().filter(|e| e.kind.is_defined()) {
            if !seen.insert(entry.name.as_str()) && !duplicates.contains(&entry.name) {
                duplicates.push(entry.name.clone());
            }
        }
        duplicates
    }
}

fn sym_err(message: String) -> LoaderError {
    LoaderError::InvalidMetadata(message)
}

fn read_string7(strings: &[u8], offset: u32, what: &str) -> Result<String, LoaderError> {
    if offset == 0 {
        return Ok(String::new());
    }
    let start = offset as usize;
    if start >= strings.len() {
        return Err(sym_err(format!(
            "symbol {what} string offset {offset} is outside the string table"
        )));
    }
    let tail = &strings[start..];
    let Some(end) = tail.iter().position(|b| *b == 0) else {
        return Err(sym_err(format!(
            "symbol {what} string at {offset} is not NUL-terminated"
        )));
    };
    Ok(String::from_utf8_lossy(&tail[..end]).into_owned())
}

/// Parse the `nlist_64` symbol table `LC_SYMTAB` points at.
/// An image without `LC_SYMTAB` yields an empty table with
/// `present: false`; a table whose ranges or entries do not
/// fit the file is an error naming the entry.
pub fn parse_symbol_table7(data: &[u8], image: &MachOImage) -> Result<SymbolTable7, LoaderError> {
    let Some(symtab) = &image.symtab else {
        return Ok(SymbolTable7::default());
    };
    let symbol_bytes = (symtab.symbol_count as usize)
        .checked_mul(16)
        .ok_or_else(|| sym_err("symbol table size overflows".to_string()))?;
    let symbol_end = (symtab.symbol_offset as usize)
        .checked_add(symbol_bytes)
        .ok_or_else(|| sym_err("symbol table range overflows".to_string()))?;
    if symbol_end > data.len() {
        return Err(sym_err(format!(
            "symbol table range {}..{} exceeds the file ({} bytes)",
            symtab.symbol_offset,
            symbol_end,
            data.len()
        )));
    }
    let string_end = (symtab.string_offset as usize)
        .checked_add(symtab.string_size as usize)
        .ok_or_else(|| sym_err("string table range overflows".to_string()))?;
    if string_end > data.len() {
        return Err(sym_err(format!(
            "string table range {}..{} exceeds the file ({} bytes)",
            symtab.string_offset,
            string_end,
            data.len()
        )));
    }
    let strings = &data[symtab.string_offset as usize..string_end];
    let section_count: usize = image.segments.iter().map(|s| s.sections.len()).sum();

    let mut entries = Vec::with_capacity(symtab.symbol_count as usize);
    for index in 0..symtab.symbol_count as usize {
        let at = symtab.symbol_offset as usize + index * 16;
        let record = &data[at..at + 16];
        let n_strx = u32::from_le_bytes(record[0..4].try_into().unwrap());
        let n_type = record[4];
        let n_sect = record[5];
        let n_desc = u16::from_le_bytes(record[6..8].try_into().unwrap());
        let n_value = u64::from_le_bytes(record[8..16].try_into().unwrap());
        let name = read_string7(strings, n_strx, "name")
            .map_err(|e| sym_err(format!("symbol {index}: {e}")))?;

        let kind = if n_type & N_STAB7 != 0 {
            SymbolKind7::Stab(StabKind7::from_n_type(n_type))
        } else {
            match n_type & N_TYPE7 {
                N_UNDF7 => SymbolKind7::Undefined,
                N_ABS7 => SymbolKind7::Absolute,
                N_SECT7 => SymbolKind7::Section,
                N_PBUD7 => SymbolKind7::PreboundUndefined,
                N_INDR7 => SymbolKind7::Indirect,
                other => {
                    return Err(sym_err(format!(
                        "symbol {index} ({name}) has invalid N_TYPE {other:#x}"
                    )));
                }
            }
        };

        let section_index = match kind {
            SymbolKind7::Section => {
                if n_sect == 0 || n_sect as usize > section_count {
                    return Err(sym_err(format!(
                        "symbol {index} ({name}) names section {n_sect}, image has {section_count} sections"
                    )));
                }
                Some(n_sect)
            }
            SymbolKind7::Stab(_) => {
                if n_sect != 0 && n_sect as usize > section_count {
                    return Err(sym_err(format!(
                        "stab symbol {index} ({name}) names section {n_sect}, image has {section_count} sections"
                    )));
                }
                if n_sect == 0 {
                    None
                } else {
                    Some(n_sect)
                }
            }
            _ => {
                if n_sect != 0 {
                    return Err(sym_err(format!(
                        "symbol {index} ({name}) is not N_SECT but names section {n_sect}"
                    )));
                }
                None
            }
        };

        let indirect_name = if kind == SymbolKind7::Indirect {
            let target = u32::try_from(n_value).map_err(|_| {
                sym_err(format!(
                    "indirect symbol {index} ({name}) target index {n_value} overflows the string table"
                ))
            })?;
            Some(
                read_string7(strings, target, "indirect target")
                    .map_err(|e| sym_err(format!("symbol {index}: {e}")))?,
            )
        } else {
            None
        };

        entries.push(SymbolEntry7 {
            index,
            name,
            kind,
            external: n_type & N_EXT7 != 0,
            private_external: n_type & N_PEXT7 != 0,
            section_index,
            desc: n_desc,
            value: n_value,
            indirect_name,
        });
    }
    Ok(SymbolTable7 {
        present: true,
        entries,
    })
}

// ---------------------------------------------------------------------
// Deployment-target validation
// ---------------------------------------------------------------------

/// The deployment target a runtime accepts images for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeploymentTarget7 {
    /// `LC_BUILD_VERSION` platform value.
    pub platform: u32,
    /// The OS version the runtime presents.
    pub os: (u32, u32, u32),
    /// Images deployed below this still load; the floor
    /// only drives a warning.
    pub floor: (u32, u32, u32),
}

impl DeploymentTarget7 {
    /// This runtime's target: iOS 18 presented, iOS 15 floor.
    pub fn ios_runtime7() -> Self {
        Self {
            platform: PLATFORM_IOS,
            os: (18, 0, 0),
            floor: (15, 0, 0),
        }
    }
}

/// Where an image's deployment target was read from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeploymentSource7 {
    BuildVersion,
    VersionMin,
    Missing,
}

/// A reason an image may not load on the target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeploymentViolation7 {
    MissingDeploymentTarget,
    UnknownPlatform(u32),
    PlatformMismatch { image: u32, target: u32 },
    RequiresNewerOs { min_os: (u32, u32, u32), os: (u32, u32, u32) },
    SdkBeforeMinOs { sdk: (u32, u32, u32), min_os: (u32, u32, u32) },
    ZeroVersion(&'static str),
}

/// A non-blocking deployment-target observation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeploymentWarning7 {
    BelowRuntimeFloor { min_os: (u32, u32, u32), floor: (u32, u32, u32) },
    BuiltWithNewerSdk { sdk: (u32, u32, u32), os: (u32, u32, u32) },
    UnknownTool(u32),
    DuplicateTool(u32),
    ZeroToolVersion(u32),
    /// Both `LC_BUILD_VERSION` and a disagreeing
    /// `LC_VERSION_MIN_*` are present; the build version
    /// wins, as dyld reads it.
    ConflictingVersionMin { version_min: (u32, u32, u32), min_os: (u32, u32, u32) },
}

/// The deployment assessment for one image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeploymentReport7 {
    pub source: DeploymentSource7,
    pub platform: Option<u32>,
    pub platform_name: Option<&'static str>,
    pub min_os: Option<(u32, u32, u32)>,
    pub sdk: Option<(u32, u32, u32)>,
    pub violations: Vec<DeploymentViolation7>,
    pub warnings: Vec<DeploymentWarning7>,
}

impl DeploymentReport7 {
    pub fn loadable(&self) -> bool {
        self.violations.is_empty()
    }
}

fn version_min_platform7(kind: u32) -> Option<u32> {
    Some(match kind {
        LC_VERSION_MIN_MACOSX => PLATFORM_MACOS,
        LC_VERSION_MIN_IPHONEOS => PLATFORM_IOS,
        LC_VERSION_MIN_TVOS => PLATFORM_TVOS,
        LC_VERSION_MIN_WATCHOS => PLATFORM_WATCHOS,
        _ => return None,
    })
}

fn assess_versions7(
    report: &mut DeploymentReport7,
    target: &DeploymentTarget7,
    platform: u32,
    min_os: (u32, u32, u32),
    sdk: (u32, u32, u32),
) {
    report.platform = Some(platform);
    report.platform_name = platform_name(platform);
    report.min_os = Some(min_os);
    report.sdk = Some(sdk);
    if report.platform_name.is_none() {
        report
            .violations
            .push(DeploymentViolation7::UnknownPlatform(platform));
    } else if platform != target.platform {
        report.violations.push(DeploymentViolation7::PlatformMismatch {
            image: platform,
            target: target.platform,
        });
    }
    if min_os == (0, 0, 0) {
        report
            .violations
            .push(DeploymentViolation7::ZeroVersion("minimum OS"));
    }
    if sdk == (0, 0, 0) {
        report
            .violations
            .push(DeploymentViolation7::ZeroVersion("SDK"));
    }
    if sdk < min_os {
        report
            .violations
            .push(DeploymentViolation7::SdkBeforeMinOs { sdk, min_os });
    }
    if min_os > target.os {
        report.violations.push(DeploymentViolation7::RequiresNewerOs {
            min_os,
            os: target.os,
        });
    }
    if min_os < target.floor {
        report.warnings.push(DeploymentWarning7::BelowRuntimeFloor {
            min_os,
            floor: target.floor,
        });
    }
    if sdk > target.os {
        report.warnings.push(DeploymentWarning7::BuiltWithNewerSdk {
            sdk,
            os: target.os,
        });
    }
}

/// Validate one `LC_BUILD_VERSION` against a target.
pub fn validate_build_version7(
    build: &BuildVersion,
    target: &DeploymentTarget7,
) -> DeploymentReport7 {
    let mut report = DeploymentReport7 {
        source: DeploymentSource7::BuildVersion,
        platform: None,
        platform_name: None,
        min_os: None,
        sdk: None,
        violations: Vec::new(),
        warnings: Vec::new(),
    };
    assess_versions7(
        &mut report,
        target,
        build.platform,
        build.min_os(),
        build.sdk_version(),
    );
    let mut seen_tools: HashSet<u32> = HashSet::new();
    for tool in &build.tools {
        if tool_name(tool.tool).is_none() {
            report.warnings.push(DeploymentWarning7::UnknownTool(tool.tool));
        }
        if !seen_tools.insert(tool.tool) {
            report
                .warnings
                .push(DeploymentWarning7::DuplicateTool(tool.tool));
        }
        if decode_version(tool.version) == (0, 0, 0) {
            report
                .warnings
                .push(DeploymentWarning7::ZeroToolVersion(tool.tool));
        }
    }
    report
}

/// Assess an image's deployment target from its bytes:
/// `LC_BUILD_VERSION` first, `LC_VERSION_MIN_*` as the
/// legacy fallback, a violation when neither is present.
pub fn assess_deployment7(
    data: &[u8],
    target: &DeploymentTarget7,
) -> Result<DeploymentReport7, LoaderError> {
    let build = find_build_version(data)
        .map_err(|e| sym_err(format!("LC_BUILD_VERSION does not parse: {e}")))?;
    let version_mins = version_min_commands(data)
        .map_err(|e| sym_err(format!("LC_VERSION_MIN does not parse: {e}")))?;
    if let Some(build) = build {
        let mut report = validate_build_version7(&build, target);
        for version_min in &version_mins {
            if version_min_platform7(version_min.kind) == Some(build.platform)
                && version_min.version != build.min_os()
            {
                report.warnings.push(DeploymentWarning7::ConflictingVersionMin {
                    version_min: version_min.version,
                    min_os: build.min_os(),
                });
            }
        }
        return Ok(report);
    }
    if let Some(version_min) = version_mins.first() {
        let mut report = DeploymentReport7 {
            source: DeploymentSource7::VersionMin,
            platform: None,
            platform_name: None,
            min_os: None,
            sdk: None,
            violations: Vec::new(),
            warnings: Vec::new(),
        };
        let platform = version_min_platform7(version_min.kind).unwrap_or(0);
        assess_versions7(
            &mut report,
            target,
            platform,
            version_min.version,
            version_min.sdk,
        );
        return Ok(report);
    }
    Ok(DeploymentReport7 {
        source: DeploymentSource7::Missing,
        platform: None,
        platform_name: None,
        min_os: None,
        sdk: None,
        violations: vec![DeploymentViolation7::MissingDeploymentTarget],
        warnings: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use macho_parser::round3::{encode_version, TOOL_CLANG, TOOL_LD, TOOL_SWIFT};
    use macho_parser::{MachOParser, Parser};

    /// Build a minimal arm64 Mach-O carrying one LC_SYMTAB
    /// with the given (name, n_type, n_sect, n_desc, n_value)
    /// entries, plus an optional LC_BUILD_VERSION.
    fn macho_with_symtab(
        entries: &[(&str, u8, u8, u16, u64)],
        build: Option<(u32, (u32, u32, u32), (u32, u32, u32))>,
        sections: u32,
    ) -> Vec<u8> {
        let mut strings: Vec<u8> = vec![0];
        let mut offsets: Vec<u32> = Vec::new();
        for (name, ..) in entries {
            if name.is_empty() {
                offsets.push(0);
            } else {
                offsets.push(strings.len() as u32);
                strings.extend_from_slice(name.as_bytes());
                strings.push(0);
            }
        }
        let ncmds = 1 + u32::from(build.is_some()) + u32::from(sections > 0);
        let symtab_cmdsize = 24u32;
        let build_cmdsize = if build.is_some() { 32 } else { 0 };
        let segment_cmdsize = if sections > 0 { 72 + sections * 80 } else { 0 };
        let sizeofcmds = symtab_cmdsize + build_cmdsize + segment_cmdsize;
        let header_size = 32usize;
        let symoff = header_size + sizeofcmds as usize;
        let stroff = symoff + entries.len() * 16;

        let mut out: Vec<u8> = Vec::new();
        let push32 = |out: &mut Vec<u8>, v: u32| out.extend_from_slice(&v.to_le_bytes());
        push32(&mut out, 0xfeed_facf);
        push32(&mut out, 0x0100_000c);
        push32(&mut out, 0);
        push32(&mut out, 2);
        push32(&mut out, ncmds);
        push32(&mut out, sizeofcmds);
        push32(&mut out, 0);
        push32(&mut out, 0);
        // LC_SYMTAB
        push32(&mut out, 0x2);
        push32(&mut out, symtab_cmdsize);
        push32(&mut out, symoff as u32);
        push32(&mut out, entries.len() as u32);
        push32(&mut out, stroff as u32);
        push32(&mut out, strings.len() as u32);
        // LC_BUILD_VERSION
        if let Some((platform, minos, sdk)) = build {
            push32(&mut out, 0x32);
            push32(&mut out, build_cmdsize);
            push32(&mut out, platform);
            push32(&mut out, encode_version(minos.0, minos.1, minos.2));
            push32(&mut out, encode_version(sdk.0, sdk.1, sdk.2));
            push32(&mut out, 1);
            push32(&mut out, TOOL_CLANG);
            push32(&mut out, encode_version(15, 0, 0));
        }
        // LC_SEGMENT_64 with `sections` zeroed sections.
        if sections > 0 {
            push32(&mut out, 0x19);
            push32(&mut out, segment_cmdsize);
            let mut name = [0u8; 16];
            name[..6].copy_from_slice(b"__TEXT");
            out.extend_from_slice(&name);
            out.extend_from_slice(&0u64.to_le_bytes()); // vmaddr
            out.extend_from_slice(&0x4000u64.to_le_bytes()); // vmsize
            out.extend_from_slice(&0u64.to_le_bytes()); // fileoff
            out.extend_from_slice(&0u64.to_le_bytes()); // filesize
            push32(&mut out, 5);
            push32(&mut out, 5);
            push32(&mut out, sections);
            push32(&mut out, 0);
            for i in 0..sections {
                let mut sectname = [0u8; 16];
                let label = format!("__s{i}");
                sectname[..label.len()].copy_from_slice(label.as_bytes());
                out.extend_from_slice(&sectname);
                out.extend_from_slice(&name);
                out.extend_from_slice(&0u64.to_le_bytes());
                out.extend_from_slice(&0u64.to_le_bytes());
                push32(&mut out, 0);
                push32(&mut out, 0);
                push32(&mut out, 0);
                push32(&mut out, 0);
                push32(&mut out, 0);
                push32(&mut out, 0);
                push32(&mut out, 0);
                push32(&mut out, 0);
            }
        }
        for (i, (_, n_type, n_sect, n_desc, n_value)) in entries.iter().enumerate() {
            push32(&mut out, offsets[i]);
            out.push(*n_type);
            out.push(*n_sect);
            out.extend_from_slice(&n_desc.to_le_bytes());
            out.extend_from_slice(&n_value.to_le_bytes());
        }
        out.extend_from_slice(&strings);
        out
    }

    fn parse_table(bytes: &[u8]) -> SymbolTable7 {
        let image = Parser::parse(bytes).expect("fixture parses");
        parse_symbol_table7(bytes, &image).expect("table parses")
    }

    #[test]
    fn symbol_table_classifies_kinds_and_stabs() {
        let bytes = macho_with_symtab(
            &[
                ("_main", N_SECT7 | N_EXT7, 1, 0, 0x1000),
                ("_helper", N_SECT7, 2, 0, 0x2000),
                ("_imported", N_UNDF7 | N_EXT7, 0, N_DESC_WEAK_REF7, 0),
                ("_constant", N_ABS7 | N_EXT7, 0, 0, 42),
                ("file.c", 0x64, 0, 0, 0x1000),
                ("_main", 0x24, 1, 0, 0x1000),
                ("", 0x2e, 0, 0, 0x1000),
            ],
            None,
            2,
        );
        let table = parse_table(&bytes);
        assert!(table.present);
        assert_eq!(table.entries.len(), 7);
        assert_eq!(table.defined_count7(), 3);
        assert_eq!(table.stab_count7(), 3);
        assert_eq!(table.lookup_defined7("_main").unwrap().value, 0x1000);
        assert_eq!(table.defined_external7().len(), 2);
        let imported = table.lookup7("_imported").unwrap();
        assert_eq!(imported.kind, SymbolKind7::Undefined);
        assert!(imported.weak_reference());
        let stabs = table.stab_entries7();
        assert_eq!(stabs[0].kind, SymbolKind7::Stab(StabKind7::SourceFile));
        assert_eq!(stabs[1].kind, SymbolKind7::Stab(StabKind7::Function));
        assert_eq!(stabs[1].section_index, Some(1));
        assert!(table.duplicate_definitions7().is_empty());
    }

    #[test]
    fn indirect_symbols_resolve_alias_names() {
        // "_alias" string offset: 1 (after leading NUL) +
        // "_target\0" (8) + "_alias\0" (7) = the target name
        // sits at offset 1.
        let bytes = macho_with_symtab(
            &[
                ("_target", N_SECT7 | N_EXT7, 1, 0, 0x3000),
                ("_alias", N_INDR7 | N_EXT7, 0, 0, 1),
            ],
            None,
            1,
        );
        let table = parse_table(&bytes);
        let alias = table.lookup7("_alias").unwrap();
        assert_eq!(alias.kind, SymbolKind7::Indirect);
        assert_eq!(alias.indirect_name.as_deref(), Some("_target"));
    }

    #[test]
    fn symbol_table_refuses_bad_ranges_and_sections() {
        let bytes = macho_with_symtab(&[("_x", N_SECT7 | N_EXT7, 9, 0, 0)], None, 2);
        let image = Parser::parse(&bytes).unwrap();
        let err = parse_symbol_table7(&bytes, &image).unwrap_err();
        assert!(err.to_string().contains("section 9"), "{err}");

        let bytes = macho_with_symtab(&[("_x", 0x04 | N_EXT7, 0, 0, 0)], None, 0);
        let image = Parser::parse(&bytes).unwrap();
        let err = parse_symbol_table7(&bytes, &image).unwrap_err();
        assert!(err.to_string().contains("invalid N_TYPE"), "{err}");

        // Truncate inside the symbol records: the parser
        // refuses these bytes itself, so parse the image
        // first and hand the table parser the short slice.
        let mut bytes = macho_with_symtab(&[("_x", N_SECT7 | N_EXT7, 1, 0, 0)], None, 1);
        let image = Parser::parse(&bytes).unwrap();
        bytes.truncate(bytes.len() - 4);
        assert!(parse_symbol_table7(&bytes, &image).is_err());
    }

    #[test]
    fn duplicate_definitions_are_reported() {
        let bytes = macho_with_symtab(
            &[
                ("_dup", N_SECT7 | N_EXT7, 1, 0, 0x1000),
                ("_dup", N_SECT7 | N_EXT7, 1, 0, 0x2000),
                ("_dup", 0x24, 1, 0, 0x1000),
            ],
            None,
            1,
        );
        let table = parse_table(&bytes);
        assert_eq!(table.duplicate_definitions7(), vec!["_dup".to_string()]);
    }

    #[test]
    fn build_version_accepts_current_ios_image() {
        let bytes = macho_with_symtab(&[], Some((PLATFORM_IOS, (16, 0, 0), (17, 0, 0))), 0);
        let report = assess_deployment7(&bytes, &DeploymentTarget7::ios_runtime7()).unwrap();
        assert!(report.loadable(), "{report:?}");
        assert_eq!(report.source, DeploymentSource7::BuildVersion);
        assert_eq!(report.platform_name, Some("iOS"));
        assert_eq!(report.min_os, Some((16, 0, 0)));
        assert!(report.warnings.is_empty());
    }

    #[test]
    fn build_version_refuses_newer_os_and_wrong_platform() {
        let target = DeploymentTarget7::ios_runtime7();
        let bytes = macho_with_symtab(&[], Some((PLATFORM_IOS, (19, 0, 0), (19, 0, 0))), 0);
        let report = assess_deployment7(&bytes, &target).unwrap();
        assert!(!report.loadable());
        assert!(report.violations.iter().any(|v| matches!(
            v,
            DeploymentViolation7::RequiresNewerOs { .. }
        )));

        let bytes = macho_with_symtab(&[], Some((PLATFORM_MACOS, (14, 0, 0), (14, 0, 0))), 0);
        let report = assess_deployment7(&bytes, &target).unwrap();
        assert!(report.violations.iter().any(|v| matches!(
            v,
            DeploymentViolation7::PlatformMismatch { .. }
        )));
    }

    #[test]
    fn build_version_warns_below_floor_and_newer_sdk() {
        let target = DeploymentTarget7::ios_runtime7();
        let bytes = macho_with_symtab(&[], Some((PLATFORM_IOS, (13, 0, 0), (19, 0, 0))), 0);
        let report = assess_deployment7(&bytes, &target).unwrap();
        assert!(report.loadable(), "{report:?}");
        assert!(report.warnings.iter().any(|w| matches!(
            w,
            DeploymentWarning7::BelowRuntimeFloor { .. }
        )));
        assert!(report.warnings.iter().any(|w| matches!(
            w,
            DeploymentWarning7::BuiltWithNewerSdk { .. }
        )));
    }

    #[test]
    fn build_version_flags_sdk_before_min_os_and_tool_issues() {
        let build = BuildVersion {
            platform: PLATFORM_IOS,
            minos: encode_version(17, 0, 0),
            sdk: encode_version(16, 0, 0),
            tools: vec![
                macho_parser::round3::BuildToolVersion {
                    tool: TOOL_SWIFT,
                    version: encode_version(5, 9, 0),
                },
                macho_parser::round3::BuildToolVersion {
                    tool: TOOL_SWIFT,
                    version: 0,
                },
                macho_parser::round3::BuildToolVersion {
                    tool: 99,
                    version: encode_version(1, 0, 0),
                },
                macho_parser::round3::BuildToolVersion {
                    tool: TOOL_LD,
                    version: encode_version(1000, 0, 0),
                },
            ],
        };
        let report = validate_build_version7(&build, &DeploymentTarget7::ios_runtime7());
        assert!(report.violations.iter().any(|v| matches!(
            v,
            DeploymentViolation7::SdkBeforeMinOs { .. }
        )));
        assert!(report
            .warnings
            .contains(&DeploymentWarning7::DuplicateTool(TOOL_SWIFT)));
        assert!(report
            .warnings
            .contains(&DeploymentWarning7::ZeroToolVersion(TOOL_SWIFT)));
        assert!(report
            .warnings
            .contains(&DeploymentWarning7::UnknownTool(99)));
    }

    #[test]
    fn missing_deployment_target_is_a_violation() {
        let bytes = macho_with_symtab(&[], None, 0);
        let report = assess_deployment7(&bytes, &DeploymentTarget7::ios_runtime7()).unwrap();
        assert_eq!(report.source, DeploymentSource7::Missing);
        assert_eq!(
            report.violations,
            vec![DeploymentViolation7::MissingDeploymentTarget]
        );
    }
}
