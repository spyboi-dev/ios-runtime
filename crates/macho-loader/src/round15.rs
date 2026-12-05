//! Mach-O loader round 15: `LC_UUID` and dylib load
//! commands, code-signature superblob structure, and
//! CodeDirectory slot verification.
//!
//! Every image carries an `LC_UUID` that ties the binary
//! to its dSYM, its crash reports, and its entry in the
//! dyld cache. `parse_uuid15` reads the command from a
//! raw load-command stream and refuses truncated or
//! duplicated commands; `format_uuid15` and
//! `parse_uuid_str15` convert between the 16 bytes and
//! the canonical hyphenated text form.
//!
//! Dylib commands (`LC_ID_DYLIB`, `LC_LOAD_DYLIB`, and
//! the weak, reexport, and upward variants) carry an
//! install name plus packed current and compatibility
//! versions. `parse_dylib_commands15` decodes them with
//! the name bounds-checked against the command size, and
//! `check_compatibility15` applies dyld's rule: the
//! library's current version must be at least the
//! client's compatibility version, and the client's
//! recorded compatibility version must not exceed the
//! library's current version.
//!
//! The code signature is a superblob: an index of slots
//! pointing at blobs (CodeDirectories, requirements,
//! entitlements, the CMS signature). `parse_superblob15`
//! validates the index against the blob magics, and
//! `parse_code_directory15` decodes a CodeDirectory
//! header across versions. `slot_hash15` reads code and
//! special slots, `verify_special_slot15` checks a
//! special slot against its data (an absent slot must
//! hold the hash of nothing, i.e. zeroes), and
//! `cd_hash15` computes the cdhash dyld reports.

use crate::round5::sha256_5;

/// `LC_UUID` load command type.
pub const LC_UUID15: u32 = 0x1b;
/// `LC_ID_DYLIB` load command type.
pub const LC_ID_DYLIB15: u32 = 0x0d;
/// `LC_LOAD_DYLIB` load command type.
pub const LC_LOAD_DYLIB15: u32 = 0x0c;
/// `LC_LOAD_WEAK_DYLIB` load command type.
pub const LC_LOAD_WEAK_DYLIB15: u32 = 0x18 | 0x8000_0000;
/// `LC_REEXPORT_DYLIB` load command type.
pub const LC_REEXPORT_DYLIB15: u32 = 0x1f;
/// `LC_LOAD_UPWARD_DYLIB` load command type.
pub const LC_LOAD_UPWARD_DYLIB15: u32 = 0x23 | 0x8000_0000;

/// Superblob magic (`CSMAGIC_EMBEDDED_SIGNATURE`).
pub const CSMAGIC_EMBEDDED_SIGNATURE15: u32 = 0xfade_0cc0;
/// CodeDirectory magic (`CSMAGIC_CODEDIRECTORY`).
pub const CSMAGIC_CODEDIRECTORY15: u32 = 0xfade_0c02;
/// Requirements magic (`CSMAGIC_REQUIREMENTS`).
pub const CSMAGIC_REQUIREMENTS15: u32 = 0xfade_0c01;
/// Blob wrapper magic (CMS signature).
pub const CSMAGIC_BLOBWRAPPER15: u32 = 0xfade_0b01;
/// Entitlements magic (`CSMAGIC_ENTITLEMENTS`).
pub const CSMAGIC_ENTITLEMENTS15: u32 = 0xfade_7171;
/// DER entitlements magic.
pub const CSMAGIC_DER_ENTITLEMENTS15: u32 = 0xfade_7172;

/// CodeDirectory flag: ad-hoc signed.
pub const CS_ADHOC15: u32 = 0x2;
/// CodeDirectory flag: hardened runtime.
pub const CS_RUNTIME15: u32 = 0x10000;
/// CodeDirectory flag: library validation.
pub const CS_LIBRARY_VALIDATION15: u32 = 0x2000;

/// A 16-byte Mach-O UUID.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Uuid15(pub [u8; 16]);

impl Uuid15 {
    /// True when every byte is zero.
    pub fn is_nil15(&self) -> bool {
        self.0.iter().all(|&b| b == 0)
    }

    /// The UUID version nibble (byte 6, high nibble).
    pub fn version15(&self) -> u8 {
        self.0[6] >> 4
    }

    /// The UUID variant bits (byte 8, top bits):
    /// 0b10 is the RFC 4122 variant.
    pub fn variant15(&self) -> u8 {
        self.0[8] >> 6
    }
}

/// Format a UUID in canonical hyphenated lowercase form.
pub fn format_uuid15(uuid: Uuid15) -> String {
    let b = &uuid.0;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7], b[8], b[9], b[10], b[11], b[12], b[13],
        b[14], b[15]
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UuidError15 {
    /// Text form has the wrong shape.
    BadFormat,
    /// Text form carries a non-hex digit.
    BadHex { at: usize },
}

/// Parse the canonical hyphenated text form. Hyphens are
/// required at the standard positions; hex digits may be
/// upper or lower case.
pub fn parse_uuid_str15(text: &str) -> Result<Uuid15, UuidError15> {
    let bytes = text.as_bytes();
    if bytes.len() != 36 {
        return Err(UuidError15::BadFormat);
    }
    for &pos in &[8usize, 13, 18, 23] {
        if bytes[pos] != b'-' {
            return Err(UuidError15::BadFormat);
        }
    }
    let mut out = [0u8; 16];
    let mut nibbles = 0usize;
    for (i, &c) in bytes.iter().enumerate() {
        if c == b'-' {
            continue;
        }
        let v = match c {
            b'0'..=b'9' => c - b'0',
            b'a'..=b'f' => c - b'a' + 10,
            b'A'..=b'F' => c - b'A' + 10,
            _ => return Err(UuidError15::BadHex { at: i }),
        };
        if nibbles % 2 == 0 {
            out[nibbles / 2] = v << 4;
        } else {
            out[nibbles / 2] |= v;
        }
        nibbles += 1;
    }
    if nibbles != 32 {
        return Err(UuidError15::BadFormat);
    }
    Ok(Uuid15(out))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandError15 {
    /// The stream ended inside a command header.
    TruncatedCommand { at: usize },
    /// A command declared a size below the 8-byte header
    /// or not a multiple of 8.
    BadCommandSize { at: usize, cmdsize: u32 },
    /// A command extends past the stream.
    CommandPastEnd { at: usize },
    /// An `LC_UUID` command with a size other than 24.
    BadUuidSize { cmdsize: u32 },
    /// Two `LC_UUID` commands in one stream.
    DuplicateUuid,
    /// No `LC_UUID` command in the stream.
    MissingUuid,
    /// A dylib command name offset outside the command.
    NameOutOfRange { at: usize },
    /// A dylib command name without a NUL terminator
    /// inside the command.
    UnterminatedName { at: usize },
    /// A dylib command name that is not valid UTF-8.
    BadNameUtf8 { at: usize },
    /// A dylib command shorter than the 24-byte header.
    ShortDylibCommand { at: usize, cmdsize: u32 },
    /// Two `LC_ID_DYLIB` commands in one stream.
    DuplicateIdDylib,
}

fn read_u32le15(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

/// Walk a raw load-command stream, invoking `f` for each
/// (offset, cmd, cmdsize) with bounds validated.
fn walk_commands15(
    stream: &[u8],
    mut f: impl FnMut(usize, u32, u32) -> Result<(), CommandError15>,
) -> Result<(), CommandError15> {
    let mut at = 0usize;
    while at < stream.len() {
        if at + 8 > stream.len() {
            return Err(CommandError15::TruncatedCommand { at });
        }
        let cmd = read_u32le15(stream, at);
        let cmdsize = read_u32le15(stream, at + 4);
        if cmdsize < 8 || cmdsize % 8 != 0 {
            return Err(CommandError15::BadCommandSize { at, cmdsize });
        }
        if at + cmdsize as usize > stream.len() {
            return Err(CommandError15::CommandPastEnd { at });
        }
        f(at, cmd, cmdsize)?;
        at += cmdsize as usize;
    }
    Ok(())
}

/// Read the `LC_UUID` from a raw load-command stream.
/// Exactly one UUID command must be present.
pub fn parse_uuid15(stream: &[u8]) -> Result<Uuid15, CommandError15> {
    let mut found: Option<Uuid15> = None;
    walk_commands15(stream, |at, cmd, cmdsize| {
        if cmd == LC_UUID15 {
            if cmdsize != 24 {
                return Err(CommandError15::BadUuidSize { cmdsize });
            }
            if found.is_some() {
                return Err(CommandError15::DuplicateUuid);
            }
            let mut uuid = [0u8; 16];
            uuid.copy_from_slice(&stream[at + 8..at + 24]);
            found = Some(Uuid15(uuid));
        }
        Ok(())
    })?;
    found.ok_or(CommandError15::MissingUuid)
}

/// A packed Mach-O version: major in bits 16-31, minor
/// in bits 8-15, patch in bits 0-7.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct PackedVersion15 {
    pub major: u16,
    pub minor: u8,
    pub patch: u8,
}

impl PackedVersion15 {
    pub fn unpack15(raw: u32) -> Self {
        PackedVersion15 {
            major: (raw >> 16) as u16,
            minor: (raw >> 8) as u8,
            patch: raw as u8,
        }
    }

    pub fn pack15(&self) -> u32 {
        ((self.major as u32) << 16) | ((self.minor as u32) << 8) | self.patch as u32
    }
}

/// The kind of a dylib load command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DylibKind15 {
    Id,
    Load,
    Weak,
    Reexport,
    Upward,
}

/// One decoded dylib load command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DylibCommand15 {
    pub kind: DylibKind15,
    pub name: String,
    pub timestamp: u32,
    pub current_version: PackedVersion15,
    pub compatibility_version: PackedVersion15,
}

fn dylib_kind15(cmd: u32) -> Option<DylibKind15> {
    match cmd {
        LC_ID_DYLIB15 => Some(DylibKind15::Id),
        LC_LOAD_DYLIB15 => Some(DylibKind15::Load),
        LC_LOAD_WEAK_DYLIB15 => Some(DylibKind15::Weak),
        LC_REEXPORT_DYLIB15 => Some(DylibKind15::Reexport),
        LC_LOAD_UPWARD_DYLIB15 => Some(DylibKind15::Upward),
        _ => None,
    }
}

/// Decode every dylib command in a raw load-command
/// stream, in command order.
pub fn parse_dylib_commands15(stream: &[u8]) -> Result<Vec<DylibCommand15>, CommandError15> {
    let mut out = Vec::new();
    let mut seen_id = false;
    walk_commands15(stream, |at, cmd, cmdsize| {
        let Some(kind) = dylib_kind15(cmd) else {
            return Ok(());
        };
        if cmdsize < 24 {
            return Err(CommandError15::ShortDylibCommand { at, cmdsize });
        }
        if kind == DylibKind15::Id {
            if seen_id {
                return Err(CommandError15::DuplicateIdDylib);
            }
            seen_id = true;
        }
        let name_off = read_u32le15(stream, at + 8) as usize;
        if name_off >= cmdsize as usize {
            return Err(CommandError15::NameOutOfRange { at });
        }
        let name_start = at + name_off;
        let name_end = at + cmdsize as usize;
        let raw = &stream[name_start..name_end];
        let nul = raw
            .iter()
            .position(|&b| b == 0)
            .ok_or(CommandError15::UnterminatedName { at })?;
        let name = std::str::from_utf8(&raw[..nul])
            .map_err(|_| CommandError15::BadNameUtf8 { at })?
            .to_string();
        out.push(DylibCommand15 {
            kind,
            name,
            timestamp: read_u32le15(stream, at + 12),
            current_version: PackedVersion15::unpack15(read_u32le15(stream, at + 16)),
            compatibility_version: PackedVersion15::unpack15(read_u32le15(stream, at + 20)),
        });
        Ok(())
    })?;
    Ok(out)
}

/// dyld's compatibility rule for a client linked against
/// `client_compat` loading a library whose `LC_ID_DYLIB`
/// declares `library_current` / `library_compat`:
/// the library's current version must be at least the
/// client's compatibility version, and the library's own
/// compatibility version must not exceed its current
/// version.
pub fn check_compatibility15(
    client_compat: PackedVersion15,
    library_current: PackedVersion15,
    library_compat: PackedVersion15,
) -> bool {
    library_current >= client_compat && library_compat <= library_current
}

/// What a superblob slot holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotKind15 {
    PrimaryCodeDirectory,
    AlternateCodeDirectory(u32),
    Requirements,
    Entitlements,
    DerEntitlements,
    CmsSignature,
    InfoSlot,
    Other(u32),
}

/// Classify a superblob slot type.
pub fn slot_kind15(slot: u32) -> SlotKind15 {
    match slot {
        0 => SlotKind15::PrimaryCodeDirectory,
        1 => SlotKind15::InfoSlot,
        2 => SlotKind15::Requirements,
        5 => SlotKind15::Entitlements,
        7 => SlotKind15::DerEntitlements,
        0x10000 => SlotKind15::CmsSignature,
        s if (0x1000..0x1005).contains(&s) => SlotKind15::AlternateCodeDirectory(s - 0x1000),
        s => SlotKind15::Other(s),
    }
}

/// One validated superblob index entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SuperblobEntry15 {
    pub slot: u32,
    pub kind: SlotKind15,
    pub offset: usize,
    pub magic: u32,
    pub length: usize,
}

/// A parsed code-signature superblob.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Superblob15 {
    pub entries: Vec<SuperblobEntry15>,
}

impl Superblob15 {
    /// The entry for a slot type, when present.
    pub fn entry15(&self, slot: u32) -> Option<&SuperblobEntry15> {
        self.entries.iter().find(|e| e.slot == slot)
    }

    /// The bytes of one entry's blob.
    pub fn blob15<'a>(&self, bytes: &'a [u8], slot: u32) -> Option<&'a [u8]> {
        let e = self.entry15(slot)?;
        bytes.get(e.offset..e.offset + e.length)
    }

    /// True when a CMS signature blob is present.
    pub fn has_cms15(&self) -> bool {
        self.entry15(0x10000).is_some()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SuperblobError15 {
    /// Fewer than the 12 header bytes.
    Truncated,
    /// Superblob magic mismatch.
    BadMagic { magic: u32 },
    /// Declared length past the input.
    LengthPastEnd { length: u32 },
    /// The index extends past the declared length.
    IndexPastEnd,
    /// Two entries for one slot type.
    DuplicateSlot { slot: u32 },
    /// An entry offset inside the header/index or past
    /// the declared length.
    BadOffset { slot: u32, offset: u32 },
    /// A blob whose own length escapes the superblob.
    BlobPastEnd { slot: u32 },
    /// A blob magic that does not match its slot.
    MagicMismatch { slot: u32, magic: u32 },
    /// Alternate CodeDirectories without a primary.
    AlternateWithoutPrimary,
    /// No CodeDirectory at all.
    MissingCodeDirectory,
    /// Two blobs overlap.
    OverlappingBlobs { slot: u32 },
}

fn read_u32be15(bytes: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

fn expected_magic15(kind: SlotKind15) -> Option<u32> {
    match kind {
        SlotKind15::PrimaryCodeDirectory | SlotKind15::AlternateCodeDirectory(_) => {
            Some(CSMAGIC_CODEDIRECTORY15)
        }
        SlotKind15::Requirements => Some(CSMAGIC_REQUIREMENTS15),
        SlotKind15::Entitlements => Some(CSMAGIC_ENTITLEMENTS15),
        SlotKind15::DerEntitlements => Some(CSMAGIC_DER_ENTITLEMENTS15),
        SlotKind15::CmsSignature => Some(CSMAGIC_BLOBWRAPPER15),
        SlotKind15::InfoSlot | SlotKind15::Other(_) => None,
    }
}

/// Parse and validate a code-signature superblob. All
/// integers in the signature are big-endian.
pub fn parse_superblob15(bytes: &[u8]) -> Result<Superblob15, SuperblobError15> {
    if bytes.len() < 12 {
        return Err(SuperblobError15::Truncated);
    }
    let magic = read_u32be15(bytes, 0);
    if magic != CSMAGIC_EMBEDDED_SIGNATURE15 {
        return Err(SuperblobError15::BadMagic { magic });
    }
    let length = read_u32be15(bytes, 4) as usize;
    if length > bytes.len() || length < 12 {
        return Err(SuperblobError15::LengthPastEnd {
            length: length as u32,
        });
    }
    let count = read_u32be15(bytes, 8) as usize;
    let index_end = 12 + count * 8;
    if index_end > length {
        return Err(SuperblobError15::IndexPastEnd);
    }
    let mut entries = Vec::new();
    for i in 0..count {
        let slot = read_u32be15(bytes, 12 + i * 8);
        let offset = read_u32be15(bytes, 16 + i * 8) as usize;
        if entries.iter().any(|e: &SuperblobEntry15| e.slot == slot) {
            return Err(SuperblobError15::DuplicateSlot { slot });
        }
        if offset < index_end || offset + 8 > length {
            return Err(SuperblobError15::BadOffset {
                slot,
                offset: offset as u32,
            });
        }
        let blob_magic = read_u32be15(bytes, offset);
        let blob_length = read_u32be15(bytes, offset + 4) as usize;
        if blob_length < 8 || offset + blob_length > length {
            return Err(SuperblobError15::BlobPastEnd { slot });
        }
        let kind = slot_kind15(slot);
        if let Some(expected) = expected_magic15(kind) {
            if blob_magic != expected {
                return Err(SuperblobError15::MagicMismatch {
                    slot,
                    magic: blob_magic,
                });
            }
        }
        entries.push(SuperblobEntry15 {
            slot,
            kind,
            offset,
            magic: blob_magic,
            length: blob_length,
        });
    }
    // Blobs must not overlap each other.
    let mut ranges: Vec<(usize, usize, u32)> = entries
        .iter()
        .map(|e| (e.offset, e.offset + e.length, e.slot))
        .collect();
    ranges.sort();
    for w in ranges.windows(2) {
        if w[1].0 < w[0].1 {
            return Err(SuperblobError15::OverlappingBlobs { slot: w[1].2 });
        }
    }
    let has_primary = entries
        .iter()
        .any(|e| e.kind == SlotKind15::PrimaryCodeDirectory);
    let has_alternate = entries
        .iter()
        .any(|e| matches!(e.kind, SlotKind15::AlternateCodeDirectory(_)));
    if has_alternate && !has_primary {
        return Err(SuperblobError15::AlternateWithoutPrimary);
    }
    if !has_primary {
        return Err(SuperblobError15::MissingCodeDirectory);
    }
    Ok(Superblob15 { entries })
}

/// A decoded CodeDirectory header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeDirectory15 {
    pub version: u32,
    pub flags: u32,
    pub hash_offset: usize,
    pub ident: String,
    pub n_special: u32,
    pub n_code: u32,
    pub code_limit: u64,
    pub hash_size: u8,
    pub hash_type: u8,
    pub page_size_log2: u8,
    pub team_id: Option<String>,
    pub length: usize,
}

impl CodeDirectory15 {
    /// Page size in bytes (1 << page_size_log2).
    pub fn page_size15(&self) -> u64 {
        1u64 << self.page_size_log2
    }

    /// True when the ad-hoc flag is set.
    pub fn is_adhoc15(&self) -> bool {
        self.flags & CS_ADHOC15 != 0
    }

    /// True when the hardened-runtime flag is set.
    pub fn is_runtime15(&self) -> bool {
        self.flags & CS_RUNTIME15 != 0
    }

    /// Number of code pages the directory covers.
    pub fn page_count15(&self) -> u64 {
        let page = self.page_size15();
        if page == 0 {
            return 0;
        }
        self.code_limit.div_ceil(page)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodeDirectoryError15 {
    Truncated,
    BadMagic { magic: u32 },
    LengthPastEnd,
    /// The header is shorter than the fields its version
    /// requires.
    ShortHeader { version: u32, length: usize },
    /// hashOffset does not leave room for the special
    /// slots before it and the code slots after it.
    BadHashOffset,
    /// pageSize log2 outside 12..=16 (4 KiB..64 KiB).
    BadPageSize { log2: u8 },
    /// hashSize disagrees with hashType.
    HashSizeMismatch { hash_type: u8, hash_size: u8 },
    /// nCode does not cover codeLimit at the page size.
    PageCountMismatch { n_code: u32, pages: u64 },
    /// The ident string is not NUL-terminated inside the
    /// blob.
    BadIdent,
}

fn hash_size_for15(hash_type: u8) -> Option<u8> {
    match hash_type {
        1 => Some(20), // SHA-1
        2 => Some(32), // SHA-256
        3 => Some(20), // SHA-256 truncated
        4 => Some(48), // SHA-384
        _ => None,
    }
}

fn read_cstr15(blob: &[u8], at: usize) -> Option<String> {
    let raw = blob.get(at..)?;
    let nul = raw.iter().position(|&b| b == 0)?;
    Some(String::from_utf8_lossy(&raw[..nul]).into_owned())
}

/// Decode a CodeDirectory blob header. Fields past the
/// base header are gated on the directory version:
/// scatter at 0x20100, team at 0x20200, codeLimit64 at
/// 0x20300.
pub fn parse_code_directory15(blob: &[u8]) -> Result<CodeDirectory15, CodeDirectoryError15> {
    if blob.len() < 44 {
        return Err(CodeDirectoryError15::Truncated);
    }
    let magic = read_u32be15(blob, 0);
    if magic != CSMAGIC_CODEDIRECTORY15 {
        return Err(CodeDirectoryError15::BadMagic { magic });
    }
    let length = read_u32be15(blob, 4) as usize;
    if length > blob.len() || length < 44 {
        return Err(CodeDirectoryError15::LengthPastEnd);
    }
    let version = read_u32be15(blob, 8);
    // Minimum header size by version.
    let min_header = if version >= 0x20300 {
        88
    } else if version >= 0x20200 {
        72
    } else if version >= 0x20100 {
        52
    } else {
        44
    };
    if length < min_header {
        return Err(CodeDirectoryError15::ShortHeader { version, length });
    }
    let flags = read_u32be15(blob, 12);
    let hash_offset = read_u32be15(blob, 16) as usize;
    let ident_offset = read_u32be15(blob, 20) as usize;
    let n_special = read_u32be15(blob, 24);
    let n_code = read_u32be15(blob, 28);
    let mut code_limit = read_u32be15(blob, 32) as u64;
    let hash_size = blob[36];
    let hash_type = blob[37];
    let page_size_log2 = blob[39];
    if !(12..=16).contains(&page_size_log2) {
        return Err(CodeDirectoryError15::BadPageSize {
            log2: page_size_log2,
        });
    }
    if let Some(expected) = hash_size_for15(hash_type) {
        if hash_size != expected {
            return Err(CodeDirectoryError15::HashSizeMismatch {
                hash_type,
                hash_size,
            });
        }
    }
    if version >= 0x20300 {
        let hi = read_u32be15(blob, 80) as u64;
        let lo = read_u32be15(blob, 84) as u64;
        let limit64 = (hi << 32) | lo;
        if limit64 != 0 {
            code_limit = limit64;
        }
    }
    let hs = hash_size as usize;
    let special_bytes = n_special as usize * hs;
    let code_bytes = n_code as usize * hs;
    if hash_offset < special_bytes || hash_offset > length {
        return Err(CodeDirectoryError15::BadHashOffset);
    }
    let pages = code_limit.div_ceil(1u64 << page_size_log2);
    if pages != n_code as u64 {
        return Err(CodeDirectoryError15::PageCountMismatch {
            n_code,
            pages,
        });
    }
    if hash_offset + code_bytes > length {
        return Err(CodeDirectoryError15::BadHashOffset);
    }
    let ident = read_cstr15(&blob[..length], ident_offset).ok_or(CodeDirectoryError15::BadIdent)?;
    let team_id = if version >= 0x20200 {
        let team_offset = read_u32be15(blob, 68) as usize;
        if team_offset == 0 {
            None
        } else {
            read_cstr15(&blob[..length], team_offset)
        }
    } else {
        None
    };
    Ok(CodeDirectory15 {
        version,
        flags,
        hash_offset,
        ident,
        n_special,
        n_code,
        code_limit,
        hash_size,
        hash_type,
        page_size_log2,
        team_id,
        length,
    })
}

/// Read one hash slot. Code slots are 0..n_code; special
/// slots are negative: -1 is the last special slot
/// before the code slots (Info.plist), -2 requirements,
/// -5 entitlements, -7 DER entitlements.
pub fn slot_hash15<'a>(blob: &'a [u8], cd: &CodeDirectory15, slot: i32) -> Option<&'a [u8]> {
    let hs = cd.hash_size as usize;
    let index: i64 = if slot >= 0 {
        if slot as u32 >= cd.n_code {
            return None;
        }
        slot as i64
    } else {
        let back = (-slot) as u32;
        if back > cd.n_special {
            return None;
        }
        -(back as i64)
    };
    let start = (cd.hash_offset as i64 + index * hs as i64) as usize;
    blob.get(start..start + hs)
}

/// Verify a special slot against its data. `data` of
/// `None` means the item is absent: the slot must then
/// hold all zeroes. Only SHA-256 directories (types 2
/// and 3) can be verified here.
pub fn verify_special_slot15(
    blob: &[u8],
    cd: &CodeDirectory15,
    slot: i32,
    data: Option<&[u8]>,
) -> bool {
    let Some(stored) = slot_hash15(blob, cd, slot) else {
        return false;
    };
    match data {
        None => stored.iter().all(|&b| b == 0),
        Some(bytes) => {
            let digest = sha256_5(bytes);
            match cd.hash_type {
                2 => stored == &digest[..],
                3 => stored == &digest[..20],
                _ => false,
            }
        }
    }
}

/// Verify one code page against its slot.
pub fn verify_code_page15(blob: &[u8], cd: &CodeDirectory15, page: &[u8], index: u32) -> bool {
    let Some(stored) = slot_hash15(blob, cd, index as i32) else {
        return false;
    };
    let digest = sha256_5(page);
    match cd.hash_type {
        2 => stored == &digest[..],
        3 => stored == &digest[..20],
        _ => false,
    }
}

/// The cdhash: SHA-256 of the CodeDirectory blob,
/// truncated to 20 bytes.
pub fn cd_hash15(blob: &[u8]) -> [u8; 20] {
    let digest = sha256_5(blob);
    let mut out = [0u8; 20];
    out.copy_from_slice(&digest[..20]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmd15(cmd: u32, payload: &[u8]) -> Vec<u8> {
        let cmdsize = (8 + payload.len()).div_ceil(8) * 8;
        let mut out = Vec::new();
        out.extend_from_slice(&cmd.to_le_bytes());
        out.extend_from_slice(&(cmdsize as u32).to_le_bytes());
        out.extend_from_slice(payload);
        out.resize(cmdsize, 0);
        out
    }

    fn dylib_cmd15(cmd: u32, name: &str, current: u32, compat: u32) -> Vec<u8> {
        let mut payload = Vec::new();
        payload.extend_from_slice(&24u32.to_le_bytes()); // name offset
        payload.extend_from_slice(&2u32.to_le_bytes()); // timestamp
        payload.extend_from_slice(&current.to_le_bytes());
        payload.extend_from_slice(&compat.to_le_bytes());
        payload.extend_from_slice(name.as_bytes());
        payload.push(0);
        cmd15(cmd, &payload)
    }

    #[test]
    fn uuid_round_trips_through_text() {
        let uuid = Uuid15([
            0x12, 0x34, 0x56, 0x78, 0x9a, 0xbc, 0x4d, 0xef, 0x81, 0x23, 0x45, 0x67, 0x89, 0xab,
            0xcd, 0xef,
        ]);
        let text = format_uuid15(uuid);
        assert_eq!(text, "12345678-9abc-4def-8123-456789abcdef");
        assert_eq!(parse_uuid_str15(&text), Ok(uuid));
        assert_eq!(uuid.version15(), 4);
        assert_eq!(uuid.variant15(), 2);
        assert!(!uuid.is_nil15());
        assert!(Uuid15([0; 16]).is_nil15());
    }

    #[test]
    fn uuid_text_refuses_bad_shapes() {
        assert_eq!(parse_uuid_str15("1234"), Err(UuidError15::BadFormat));
        assert_eq!(
            parse_uuid_str15("123456789abc-4def-8123-456789abcdef"),
            Err(UuidError15::BadFormat)
        );
        assert_eq!(
            parse_uuid_str15("12345678-9abc-4def-8123-456789abcdeg"),
            Err(UuidError15::BadHex { at: 35 })
        );
        // Uppercase parses to the same bytes.
        let upper = parse_uuid_str15("12345678-9ABC-4DEF-8123-456789ABCDEF").unwrap();
        assert_eq!(upper.0[0], 0x12);
    }

    #[test]
    fn uuid_command_parses_and_refuses_duplicates() {
        let mut stream = cmd15(LC_UUID15, &[7u8; 16]);
        stream.extend(cmd15(0x2, &[0u8; 8])); // unrelated command
        assert_eq!(parse_uuid15(&stream), Ok(Uuid15([7; 16])));
        stream.extend(cmd15(LC_UUID15, &[9u8; 16]));
        assert_eq!(parse_uuid15(&stream), Err(CommandError15::DuplicateUuid));
        assert_eq!(
            parse_uuid15(&cmd15(0x2, &[0u8; 8])),
            Err(CommandError15::MissingUuid)
        );
        assert_eq!(
            parse_uuid15(&cmd15(LC_UUID15, &[1u8; 8])),
            Err(CommandError15::BadUuidSize { cmdsize: 16 })
        );
    }

    #[test]
    fn command_stream_bounds_are_checked() {
        let mut bad = Vec::new();
        bad.extend_from_slice(&LC_UUID15.to_le_bytes());
        bad.extend_from_slice(&7u32.to_le_bytes());
        assert_eq!(
            parse_uuid15(&bad),
            Err(CommandError15::BadCommandSize { at: 0, cmdsize: 7 })
        );
        let mut past = Vec::new();
        past.extend_from_slice(&LC_UUID15.to_le_bytes());
        past.extend_from_slice(&24u32.to_le_bytes());
        past.extend_from_slice(&[0u8; 4]);
        assert_eq!(
            parse_uuid15(&past),
            Err(CommandError15::CommandPastEnd { at: 0 })
        );
    }

    #[test]
    fn dylib_commands_decode_names_and_versions() {
        let mut stream = dylib_cmd15(
            LC_ID_DYLIB15,
            "/usr/lib/libfoo.dylib",
            PackedVersion15 { major: 2, minor: 5, patch: 1 }.pack15(),
            PackedVersion15 { major: 1, minor: 0, patch: 0 }.pack15(),
        );
        stream.extend(dylib_cmd15(
            LC_LOAD_WEAK_DYLIB15,
            "@rpath/libbar.dylib",
            PackedVersion15 { major: 0, minor: 9, patch: 0 }.pack15(),
            0,
        ));
        let cmds = parse_dylib_commands15(&stream).unwrap();
        assert_eq!(cmds.len(), 2);
        assert_eq!(cmds[0].kind, DylibKind15::Id);
        assert_eq!(cmds[0].name, "/usr/lib/libfoo.dylib");
        assert_eq!(
            cmds[0].current_version,
            PackedVersion15 { major: 2, minor: 5, patch: 1 }
        );
        assert_eq!(cmds[1].kind, DylibKind15::Weak);
        // Duplicate LC_ID_DYLIB refuses.
        stream.extend(dylib_cmd15(LC_ID_DYLIB15, "/x", 0, 0));
        assert_eq!(
            parse_dylib_commands15(&stream),
            Err(CommandError15::DuplicateIdDylib)
        );
    }

    #[test]
    fn dylib_name_bounds_are_checked() {
        // Name offset past the command.
        let mut payload = Vec::new();
        payload.extend_from_slice(&999u32.to_le_bytes());
        payload.extend_from_slice(&[0u8; 12]);
        let stream = cmd15(LC_LOAD_DYLIB15, &payload);
        assert_eq!(
            parse_dylib_commands15(&stream),
            Err(CommandError15::NameOutOfRange { at: 0 })
        );
        // Name with no NUL before the command ends.
        let mut payload = Vec::new();
        payload.extend_from_slice(&24u32.to_le_bytes());
        payload.extend_from_slice(&[0u8; 12]);
        payload.extend_from_slice(b"abcdefgh");
        let stream = cmd15(LC_LOAD_DYLIB15, &payload);
        assert_eq!(
            parse_dylib_commands15(&stream),
            Err(CommandError15::UnterminatedName { at: 0 })
        );
    }

    #[test]
    fn packed_versions_order_and_compatibility() {
        let v = |a: u16, b: u8, c: u8| PackedVersion15 {
            major: a,
            minor: b,
            patch: c,
        };
        assert_eq!(PackedVersion15::unpack15(v(3, 2, 1).pack15()), v(3, 2, 1));
        assert!(v(2, 0, 0) > v(1, 9, 9));
        // Library at 2.5 satisfies a client needing 1.0.
        assert!(check_compatibility15(v(1, 0, 0), v(2, 5, 0), v(1, 0, 0)));
        // Library at 1.5 does not satisfy a client needing 2.0.
        assert!(!check_compatibility15(v(2, 0, 0), v(1, 5, 0), v(1, 0, 0)));
        // A library whose compat exceeds its current is broken.
        assert!(!check_compatibility15(v(1, 0, 0), v(2, 0, 0), v(3, 0, 0)));
    }

    fn blob15(magic: u32, body: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&magic.to_be_bytes());
        out.extend_from_slice(&((8 + body.len()) as u32).to_be_bytes());
        out.extend_from_slice(body);
        out
    }

    fn superblob15(entries: &[(u32, Vec<u8>)]) -> Vec<u8> {
        let header = 12 + entries.len() * 8;
        let total: usize = header + entries.iter().map(|(_, b)| b.len()).sum::<usize>();
        let mut out = Vec::new();
        out.extend_from_slice(&CSMAGIC_EMBEDDED_SIGNATURE15.to_be_bytes());
        out.extend_from_slice(&(total as u32).to_be_bytes());
        out.extend_from_slice(&(entries.len() as u32).to_be_bytes());
        let mut offset = header;
        for (slot, blob) in entries {
            out.extend_from_slice(&slot.to_be_bytes());
            out.extend_from_slice(&(offset as u32).to_be_bytes());
            offset += blob.len();
        }
        for (_, blob) in entries {
            out.extend_from_slice(blob);
        }
        out
    }

    fn code_directory15_blob() -> Vec<u8> {
        // Version 0x20200, SHA-256, 4 KiB pages, codeLimit
        // 5000 (2 pages), 2 special slots, ident + team.
        let ident = b"com.example.app\0";
        let team = b"TEAM123456\0";
        let header = 72usize;
        let ident_off = header;
        let team_off = ident_off + ident.len();
        let hash_off = team_off + team.len() + 2 * 32; // 2 special slots first
        let length = hash_off + 2 * 32;
        let mut blob = vec![0u8; length];
        let put = |blob: &mut [u8], at: usize, v: u32| {
            blob[at..at + 4].copy_from_slice(&v.to_be_bytes());
        };
        put(&mut blob, 0, CSMAGIC_CODEDIRECTORY15);
        put(&mut blob, 4, length as u32);
        put(&mut blob, 8, 0x20200);
        put(&mut blob, 12, CS_RUNTIME15);
        put(&mut blob, 16, hash_off as u32);
        put(&mut blob, 20, ident_off as u32);
        put(&mut blob, 24, 2); // nSpecial
        put(&mut blob, 28, 2); // nCode
        put(&mut blob, 32, 5000); // codeLimit
        blob[36] = 32; // hashSize
        blob[37] = 2; // hashType SHA-256
        blob[39] = 12; // pageSize log2
        put(&mut blob, 68, team_off as u32);
        blob[ident_off..ident_off + ident.len()].copy_from_slice(ident);
        blob[team_off..team_off + team.len()].copy_from_slice(team);
        // Special slot -1 (Info.plist) holds its hash;
        // special slot -2 (requirements) stays zero.
        let info_hash = sha256_5(b"<plist/>");
        blob[hash_off - 32..hash_off].copy_from_slice(&info_hash);
        // Code pages.
        let page0 = sha256_5(b"page-zero");
        let page1 = sha256_5(b"page-one");
        blob[hash_off..hash_off + 32].copy_from_slice(&page0);
        blob[hash_off + 32..hash_off + 64].copy_from_slice(&page1);
        blob
    }

    #[test]
    fn superblob_parses_slots_and_blobs() {
        let cd = code_directory15_blob();
        let bytes = superblob15(&[
            (0, cd.clone()),
            (2, blob15(CSMAGIC_REQUIREMENTS15, &[1, 2, 3, 4])),
            (0x10000, blob15(CSMAGIC_BLOBWRAPPER15, &[9, 9])),
        ]);
        let sb = parse_superblob15(&bytes).unwrap();
        assert_eq!(sb.entries.len(), 3);
        assert!(sb.has_cms15());
        assert_eq!(sb.blob15(&bytes, 0), Some(cd.as_slice()));
        assert_eq!(slot_kind15(0x1001), SlotKind15::AlternateCodeDirectory(1));
        assert_eq!(slot_kind15(7), SlotKind15::DerEntitlements);
    }

    #[test]
    fn superblob_refuses_bad_structure() {
        let cd = code_directory15_blob();
        // Alternate without primary.
        let bytes = superblob15(&[(0x1000, cd.clone())]);
        assert_eq!(
            parse_superblob15(&bytes),
            Err(SuperblobError15::AlternateWithoutPrimary)
        );
        // No CodeDirectory at all.
        let bytes = superblob15(&[(2, blob15(CSMAGIC_REQUIREMENTS15, &[]))]);
        assert_eq!(
            parse_superblob15(&bytes),
            Err(SuperblobError15::MissingCodeDirectory)
        );
        // Duplicate slot.
        let bytes = superblob15(&[(0, cd.clone()), (0, cd.clone())]);
        assert_eq!(
            parse_superblob15(&bytes),
            Err(SuperblobError15::DuplicateSlot { slot: 0 })
        );
        // Requirements slot carrying the wrong magic.
        let bytes = superblob15(&[(0, cd), (2, blob15(CSMAGIC_ENTITLEMENTS15, &[]))]);
        assert_eq!(
            parse_superblob15(&bytes),
            Err(SuperblobError15::MagicMismatch {
                slot: 2,
                magic: CSMAGIC_ENTITLEMENTS15
            })
        );
        // Bad superblob magic.
        assert_eq!(
            parse_superblob15(&[0u8; 12]),
            Err(SuperblobError15::BadMagic { magic: 0 })
        );
    }

    #[test]
    fn code_directory_decodes_header_fields() {
        let blob = code_directory15_blob();
        let cd = parse_code_directory15(&blob).unwrap();
        assert_eq!(cd.version, 0x20200);
        assert_eq!(cd.ident, "com.example.app");
        assert_eq!(cd.team_id.as_deref(), Some("TEAM123456"));
        assert_eq!(cd.page_size15(), 4096);
        assert_eq!(cd.page_count15(), 2);
        assert!(cd.is_runtime15());
        assert!(!cd.is_adhoc15());
    }

    #[test]
    fn code_directory_refuses_inconsistent_headers() {
        let mut blob = code_directory15_blob();
        blob[39] = 20; // pageSize log2 out of range
        assert_eq!(
            parse_code_directory15(&blob),
            Err(CodeDirectoryError15::BadPageSize { log2: 20 })
        );
        let mut blob = code_directory15_blob();
        blob[36] = 20; // SHA-256 must be 32 bytes
        assert_eq!(
            parse_code_directory15(&blob),
            Err(CodeDirectoryError15::HashSizeMismatch {
                hash_type: 2,
                hash_size: 20
            })
        );
        let mut blob = code_directory15_blob();
        blob[28..32].copy_from_slice(&3u32.to_be_bytes()); // nCode 3, pages 2
        assert_eq!(
            parse_code_directory15(&blob),
            Err(CodeDirectoryError15::PageCountMismatch {
                n_code: 3,
                pages: 2
            })
        );
    }

    #[test]
    fn slot_hashes_and_verification() {
        let blob = code_directory15_blob();
        let cd = parse_code_directory15(&blob).unwrap();
        assert!(slot_hash15(&blob, &cd, 0).is_some());
        assert!(slot_hash15(&blob, &cd, 2).is_none());
        assert!(slot_hash15(&blob, &cd, -3).is_none());
        // Info slot verifies against its plist bytes.
        assert!(verify_special_slot15(&blob, &cd, -1, Some(b"<plist/>")));
        assert!(!verify_special_slot15(&blob, &cd, -1, Some(b"other")));
        // Requirements slot is absent: zero hash verifies
        // only against None.
        assert!(verify_special_slot15(&blob, &cd, -2, None));
        assert!(!verify_special_slot15(&blob, &cd, -2, Some(b"req")));
        // Code pages verify.
        assert!(verify_code_page15(&blob, &cd, b"page-zero", 0));
        assert!(!verify_code_page15(&blob, &cd, b"page-one", 0));
        assert!(verify_code_page15(&blob, &cd, b"page-one", 1));
    }

    #[test]
    fn cd_hash_is_stable_and_content_sensitive() {
        let blob = code_directory15_blob();
        let a = cd_hash15(&blob);
        assert_eq!(a, cd_hash15(&blob));
        let mut changed = blob.clone();
        changed[12] ^= 1;
        assert_ne!(a, cd_hash15(&changed));
        // cdhash is the first 20 bytes of SHA-256(blob).
        assert_eq!(&a[..], &sha256_5(&blob)[..20]);
    }
}
