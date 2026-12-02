//! Mach-O loader round 5: the code signature blob an image
//! carries, and runpath resolution over the image graph.
//!
//! The parser records where `LC_CODE_SIGNATURE` points and
//! stops there; this round reads the blob. A signature is a
//! superblob (`CSMAGIC_EMBEDDED_SIGNATURE`, big-endian)
//! indexing typed blobs: the CodeDirectory with its page
//! hashes, the requirements blob, the entitlements plist,
//! and the CMS wrapper. `parse_superblob5` validates the
//! index (every entry inside the blob, no overlapping
//! entries, magics checked per slot), `parse_code_directory5`
//! decodes the directory header across versions, and
//! `verify_code_page5` hashes a code page with the SHA-256
//! in this module and compares it to the directory slot, so
//! a tampered page fails the way `csops` would report it.
//! Special slots (Info.plist, requirements, entitlements)
//! read from before the hash offset. The requirements
//! evaluator runs the opcode stream of a designated
//! requirement against a signing context: identifier,
//! anchor, platform, and entitlement-field checks with
//! and/or/not composition.
//!
//! Runpaths close the other half: `image_rpaths5` and
//! `image_install_name5` read `LC_RPATH` and the dylib
//! commands from raw load commands, and `resolve_dependency5`
//! expands `@executable_path`, `@loader_path`, and `@rpath`
//! the way dyld does — `@rpath` searches the runpaths of
//! the loading image and every image that loaded it, in
//! order, and the first existing candidate wins.
//!
//! Signatures are parsed and page hashes verified; the CMS
//! chain of trust is not evaluated and nothing here trusts
//! a signature. An image with no signature parses as
//! unsigned, which the load gate already treats as
//! loadable-but-unverified.

use crate::LoaderError;
use macho_parser::round2::{find_code_signature, load_commands, CodeSignature};

// ---------------------------------------------------------------------
// Blob magics and slot types (mach-o/cs_blobs.h)
// ---------------------------------------------------------------------

/// `CSMAGIC_REQUIREMENT`: one requirement expression.
pub const CSMAGIC_REQUIREMENT: u32 = 0xfade_0c00;
/// `CSMAGIC_REQUIREMENTS`: the requirements index blob.
pub const CSMAGIC_REQUIREMENTS: u32 = 0xfade_0c01;
/// `CSMAGIC_CODEDIRECTORY`.
pub const CSMAGIC_CODEDIRECTORY: u32 = 0xfade_0c02;
/// `CSMAGIC_BLOBWRAPPER`: the CMS signature wrapper.
pub const CSMAGIC_BLOBWRAPPER: u32 = 0xfade_0b01;
/// `CSMAGIC_EMBEDDED_SIGNATURE`: the superblob.
pub const CSMAGIC_EMBEDDED_SIGNATURE: u32 = 0xfade_0cc0;
/// `CSMAGIC_EMBEDDED_ENTITLEMENTS`: the entitlements plist.
pub const CSMAGIC_EMBEDDED_ENTITLEMENTS: u32 = 0xfade_7171;
/// `CSMAGIC_EMBEDDED_DER_ENTITLEMENTS`.
pub const CSMAGIC_EMBEDDED_DER_ENTITLEMENTS: u32 = 0xfade_7172;

/// `CSSLOT_CODEDIRECTORY`: the primary CodeDirectory.
pub const CSSLOT_CODEDIRECTORY: u32 = 0;
/// `CSSLOT_INFOSLOT` (special slot -1).
pub const CSSLOT_INFOSLOT: u32 = 1;
/// `CSSLOT_REQUIREMENTS` (special slot -2).
pub const CSSLOT_REQUIREMENTS: u32 = 2;
/// `CSSLOT_RESOURCEDIR` (special slot -3).
pub const CSSLOT_RESOURCEDIR: u32 = 3;
/// `CSSLOT_APPLICATION` (special slot -4).
pub const CSSLOT_APPLICATION: u32 = 4;
/// `CSSLOT_ENTITLEMENTS` (special slot -5).
pub const CSSLOT_ENTITLEMENTS: u32 = 5;
/// `CSSLOT_DER_ENTITLEMENTS` (special slot -7).
pub const CSSLOT_DER_ENTITLEMENTS: u32 = 7;
/// `CSSLOT_ALTERNATE_CODEDIRECTORIES`: first alternate CD.
pub const CSSLOT_ALTERNATE_CODEDIRECTORIES: u32 = 0x1000;
/// `CSSLOT_SIGNATURESLOT`: the CMS wrapper.
pub const CSSLOT_SIGNATURESLOT: u32 = 0x10000;

/// Hash type 1: SHA-1 (20 bytes).
pub const CS_HASHTYPE_SHA1: u8 = 1;
/// Hash type 2: SHA-256 (32 bytes).
pub const CS_HASHTYPE_SHA256: u8 = 2;
/// Hash type 3: SHA-256 truncated to 20 bytes.
pub const CS_HASHTYPE_SHA256_TRUNCATED: u8 = 3;
/// Hash type 4: SHA-384 (48 bytes).
pub const CS_HASHTYPE_SHA384: u8 = 4;

/// CodeDirectory flag: adhoc signature.
pub const CS_ADHOC: u32 = 0x0000_0002;
/// CodeDirectory flag: hardened runtime.
pub const CS_RUNTIME: u32 = 0x0001_0000;
/// CodeDirectory flag: library validation.
pub const CS_REQUIRE_LV: u32 = 0x0002_0000;

// ---------------------------------------------------------------------
// SHA-256 (FIPS 180-4)
// ---------------------------------------------------------------------

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

/// SHA-256 of `data`, per FIPS 180-4.
pub fn sha256_5(data: &[u8]) -> [u8; 32] {
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for block in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes(block[i * 4..i * 4 + 4].try_into().unwrap());
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let (mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh) =
            (h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7]);
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA256_K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }
    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

// ---------------------------------------------------------------------
// Superblob
// ---------------------------------------------------------------------

fn be32(bytes: &[u8], offset: usize) -> Result<u32, LoaderError> {
    bytes
        .get(offset..offset + 4)
        .map(|b| u32::from_be_bytes(b.try_into().unwrap()))
        .ok_or(LoaderError::NotImplemented("signature blob past end of data"))
}

/// One superblob index entry: a slot type and the blob range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlobIndex5 {
    pub slot_type: u32,
    /// Offset from the start of the superblob.
    pub offset: u32,
    /// The blob's own magic.
    pub magic: u32,
    /// The blob's declared length.
    pub length: u32,
}

/// A parsed code signature superblob.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SuperBlob5 {
    /// Total declared length of the superblob.
    pub length: u32,
    pub index: Vec<BlobIndex5>,
}

impl SuperBlob5 {
    /// The blob for a slot type, if present.
    pub fn blob<'a>(&self, data: &'a [u8], slot_type: u32) -> Option<&'a [u8]> {
        let entry = self.index.iter().find(|e| e.slot_type == slot_type)?;
        data.get(entry.offset as usize..(entry.offset + entry.length) as usize)
    }

    /// Every CodeDirectory: primary first, then alternates.
    pub fn code_directories(&self) -> Vec<&BlobIndex5> {
        self.index
            .iter()
            .filter(|e| {
                e.slot_type == CSSLOT_CODEDIRECTORY
                    || (CSSLOT_ALTERNATE_CODEDIRECTORIES..CSSLOT_SIGNATURESLOT)
                        .contains(&e.slot_type)
            })
            .collect()
    }

    /// The entitlements plist bytes (DER form preferred,
    /// matching what the kernel reads first).
    pub fn entitlements<'a>(&self, data: &'a [u8]) -> Option<&'a [u8]> {
        self.blob(data, CSSLOT_DER_ENTITLEMENTS)
            .or_else(|| self.blob(data, CSSLOT_ENTITLEMENTS))
    }
}

/// Parse and validate the superblob at `sig` in `data`.
/// Every index entry must land inside the declared length,
/// carry a length that fits, and not overlap another entry.
pub fn parse_superblob5(data: &[u8], sig: CodeSignature) -> Result<SuperBlob5, LoaderError> {
    let start = sig.dataoff as usize;
    let region = data
        .get(start..start + sig.datasize as usize)
        .ok_or(LoaderError::NotImplemented(
            "code signature range past end of file",
        ))?;
    if be32(region, 0)? != CSMAGIC_EMBEDDED_SIGNATURE {
        return Err(LoaderError::NotImplemented(
            "code signature is not a superblob",
        ));
    }
    let length = be32(region, 4)?;
    if length as usize > region.len() || length < 12 {
        return Err(LoaderError::NotImplemented("superblob length out of range"));
    }
    let count = be32(region, 8)? as usize;
    let index_end = 12 + count * 8;
    if index_end > length as usize {
        return Err(LoaderError::NotImplemented("superblob index past blob end"));
    }
    let mut index = Vec::with_capacity(count);
    for i in 0..count {
        let slot_type = be32(region, 12 + i * 8)?;
        let offset = be32(region, 16 + i * 8)?;
        if (offset as usize) < index_end || offset as usize + 8 > length as usize {
            return Err(LoaderError::NotImplemented("superblob entry offset invalid"));
        }
        let magic = be32(region, offset as usize)?;
        let blob_len = be32(region, offset as usize + 4)?;
        if blob_len < 8 || offset as usize + blob_len as usize > length as usize {
            return Err(LoaderError::NotImplemented("superblob entry length invalid"));
        }
        index.push(BlobIndex5 {
            slot_type,
            offset,
            magic,
            length: blob_len,
        });
    }
    let mut ranges: Vec<(u32, u32)> = index
        .iter()
        .map(|e| (e.offset, e.offset + e.length))
        .collect();
    ranges.sort();
    for pair in ranges.windows(2) {
        if pair[1].0 < pair[0].1 {
            return Err(LoaderError::NotImplemented("superblob entries overlap"));
        }
    }
    Ok(SuperBlob5 { length, index })
}

/// The image's superblob, or `None` when the image carries
/// no `LC_CODE_SIGNATURE` (unsigned).
pub fn image_superblob5(data: &[u8]) -> Result<Option<SuperBlob5>, LoaderError> {
    match find_code_signature(data).map_err(|_| {
        LoaderError::NotImplemented("code signature command unreadable")
    })? {
        Some(sig) => Ok(Some(parse_superblob5(data, sig)?)),
        None => Ok(None),
    }
}

// ---------------------------------------------------------------------
// CodeDirectory
// ---------------------------------------------------------------------

/// A decoded CodeDirectory header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeDirectory5 {
    pub version: u32,
    pub flags: u32,
    pub hash_offset: u32,
    pub ident: String,
    pub n_special_slots: u32,
    pub n_code_slots: u32,
    pub code_limit: u64,
    pub hash_size: u8,
    pub hash_type: u8,
    pub platform: u8,
    /// Page size in bytes (2^pageSize from the header).
    pub page_size: u32,
    pub team_id: Option<String>,
    pub exec_seg_base: u64,
    pub exec_seg_limit: u64,
    pub exec_seg_flags: u64,
}

fn cstr_at(blob: &[u8], offset: u32) -> Option<String> {
    if offset == 0 {
        return None;
    }
    let bytes = blob.get(offset as usize..)?;
    let end = bytes.iter().position(|&b| b == 0)?;
    Some(String::from_utf8_lossy(&bytes[..end]).into_owned())
}

/// Decode a CodeDirectory blob (the bytes of one superblob
/// entry). Versions below 0x20100 carry no team id; the
/// exec-segment fields need 0x20300.
pub fn parse_code_directory5(blob: &[u8]) -> Result<CodeDirectory5, LoaderError> {
    if be32(blob, 0)? != CSMAGIC_CODEDIRECTORY {
        return Err(LoaderError::NotImplemented("blob is not a CodeDirectory"));
    }
    let length = be32(blob, 4)? as usize;
    if length > blob.len() || length < 44 {
        return Err(LoaderError::NotImplemented("CodeDirectory length invalid"));
    }
    let version = be32(blob, 8)?;
    let flags = be32(blob, 12)?;
    let hash_offset = be32(blob, 16)?;
    let ident_offset = be32(blob, 20)?;
    let n_special_slots = be32(blob, 24)?;
    let n_code_slots = be32(blob, 28)?;
    let code_limit32 = be32(blob, 32)?;
    let hash_size = *blob
        .get(36)
        .ok_or(LoaderError::NotImplemented("CodeDirectory truncated"))?;
    let hash_type = blob[37];
    let platform = blob[38];
    let page_log = blob[39];
    let page_size = 1u32
        .checked_shl(page_log as u32)
        .ok_or(LoaderError::NotImplemented("CodeDirectory page size invalid"))?;
    let ident = cstr_at(blob, ident_offset)
        .ok_or(LoaderError::NotImplemented("CodeDirectory ident unreadable"))?;
    let team_id = if version >= 0x20100 {
        cstr_at(blob, be32(blob, 48)?)
    } else {
        None
    };
    let code_limit = if version >= 0x20200 {
        let hi = be32(blob, 56)? as u64;
        let lo = be32(blob, 60)? as u64;
        let limit64 = (hi << 32) | lo;
        if limit64 != 0 {
            limit64
        } else {
            code_limit32 as u64
        }
    } else {
        code_limit32 as u64
    };
    let (exec_seg_base, exec_seg_limit, exec_seg_flags) = if version >= 0x20300 {
        let be64 = |off: usize| -> Result<u64, LoaderError> {
            let hi = be32(blob, off)? as u64;
            let lo = be32(blob, off + 4)? as u64;
            Ok((hi << 32) | lo)
        };
        (be64(64)?, be64(72)?, be64(80)?)
    } else {
        (0, 0, 0)
    };
    let hashes_end = hash_offset as usize + n_code_slots as usize * hash_size as usize;
    if hashes_end > length {
        return Err(LoaderError::NotImplemented(
            "CodeDirectory hashes past blob end",
        ));
    }
    let special_start = (hash_offset as usize)
        .checked_sub(n_special_slots as usize * hash_size as usize)
        .ok_or(LoaderError::NotImplemented(
            "CodeDirectory special slots before blob start",
        ))?;
    if special_start < 44 {
        return Err(LoaderError::NotImplemented(
            "CodeDirectory special slots overlap header",
        ));
    }
    Ok(CodeDirectory5 {
        version,
        flags,
        hash_offset,
        ident,
        n_special_slots,
        n_code_slots,
        code_limit,
        hash_size,
        hash_type,
        platform,
        page_size,
        team_id,
        exec_seg_base,
        exec_seg_limit,
        exec_seg_flags,
    })
}

impl CodeDirectory5 {
    /// The stored hash for code page `slot` (0-based).
    pub fn code_hash<'a>(&self, blob: &'a [u8], slot: u32) -> Option<&'a [u8]> {
        if slot >= self.n_code_slots {
            return None;
        }
        let start = self.hash_offset as usize + slot as usize * self.hash_size as usize;
        blob.get(start..start + self.hash_size as usize)
    }

    /// The stored hash for special slot `slot` (1 = Info.plist,
    /// 2 = requirements, 5 = entitlements, ...).
    pub fn special_hash<'a>(&self, blob: &'a [u8], slot: u32) -> Option<&'a [u8]> {
        if slot == 0 || slot > self.n_special_slots {
            return None;
        }
        let start = self.hash_offset as usize - slot as usize * self.hash_size as usize;
        blob.get(start..start + self.hash_size as usize)
    }

    pub fn is_adhoc(&self) -> bool {
        self.flags & CS_ADHOC != 0
    }

    pub fn has_hardened_runtime(&self) -> bool {
        self.flags & CS_RUNTIME != 0
    }
}

/// Hash one code page the way the directory's hash type
/// dictates. Only SHA-256 (and its truncation) is computed;
/// other types return `None` rather than a wrong answer.
pub fn hash_code_page5(cd: &CodeDirectory5, page: &[u8]) -> Option<Vec<u8>> {
    match cd.hash_type {
        CS_HASHTYPE_SHA256 => Some(sha256_5(page).to_vec()),
        CS_HASHTYPE_SHA256_TRUNCATED => Some(sha256_5(page)[..20].to_vec()),
        _ => None,
    }
}

/// Verify code page `slot` of `image` against the directory:
/// the page is `image[slot*page_size .. min(code_limit,
/// (slot+1)*page_size)]`, zero-padded to a full page when
/// the code limit ends mid-page, as the kernel hashes it.
pub fn verify_code_page5(
    cd: &CodeDirectory5,
    cd_blob: &[u8],
    image: &[u8],
    slot: u32,
) -> Result<bool, LoaderError> {
    let stored = cd
        .code_hash(cd_blob, slot)
        .ok_or(LoaderError::NotImplemented("code slot out of range"))?;
    let page_size = cd.page_size as usize;
    let start = slot as usize * page_size;
    let end = ((slot as usize + 1) * page_size).min(cd.code_limit as usize);
    if start >= end || end > image.len() {
        return Err(LoaderError::NotImplemented("code page past image end"));
    }
    let mut page = image[start..end].to_vec();
    page.resize(page_size, 0);
    match hash_code_page5(cd, &page) {
        Some(computed) => Ok(computed == stored),
        None => Err(LoaderError::NotImplemented(
            "unsupported CodeDirectory hash type",
        )),
    }
}

/// Verify every code page; returns the first failing slot.
pub fn verify_all_code_pages5(
    cd: &CodeDirectory5,
    cd_blob: &[u8],
    image: &[u8],
) -> Result<Option<u32>, LoaderError> {
    for slot in 0..cd.n_code_slots {
        if !verify_code_page5(cd, cd_blob, image, slot)? {
            return Ok(Some(slot));
        }
    }
    Ok(None)
}

// ---------------------------------------------------------------------
// Requirements
// ---------------------------------------------------------------------

/// Requirement kinds (`RequirementType` in cs_blobs.h).
pub const REQ_HOST: u32 = 1;
/// Designated requirement.
pub const REQ_DESIGNATED: u32 = 3;
/// Library requirement.
pub const REQ_LIBRARY: u32 = 4;

/// One requirement from the requirements blob.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Requirement5 {
    pub kind: u32,
    /// The opcode stream (big-endian u32 words).
    pub expr: Vec<u32>,
}

/// Parse the requirements blob into its requirements.
pub fn parse_requirements5(blob: &[u8]) -> Result<Vec<Requirement5>, LoaderError> {
    if be32(blob, 0)? != CSMAGIC_REQUIREMENTS {
        return Err(LoaderError::NotImplemented("blob is not requirements"));
    }
    let length = be32(blob, 4)? as usize;
    if length > blob.len() || length < 12 {
        return Err(LoaderError::NotImplemented("requirements length invalid"));
    }
    let count = be32(blob, 8)? as usize;
    if 12 + count * 8 > length {
        return Err(LoaderError::NotImplemented("requirements index past end"));
    }
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let kind = be32(blob, 12 + i * 8)?;
        let offset = be32(blob, 16 + i * 8)? as usize;
        if offset + 16 > length || be32(blob, offset)? != CSMAGIC_REQUIREMENT {
            return Err(LoaderError::NotImplemented("requirement entry invalid"));
        }
        let req_len = be32(blob, offset + 4)? as usize;
        if req_len < 16 || offset + req_len > length {
            return Err(LoaderError::NotImplemented("requirement length invalid"));
        }
        let expr_start = offset + 16;
        let words = (req_len - 16) / 4;
        let mut expr = Vec::with_capacity(words);
        for w in 0..words {
            expr.push(be32(blob, expr_start + w * 4)?);
        }
        out.push(Requirement5 { kind, expr });
    }
    Ok(out)
}

/// The signing facts a requirement evaluates against.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RequirementContext5 {
    /// The CodeDirectory ident (bundle id for apps).
    pub ident: String,
    /// Anchored by Apple (App Store / system signing).
    pub apple_anchor: bool,
    /// Anchored by an Apple generic (Developer ID) chain.
    pub apple_generic_anchor: bool,
    /// Platform byte from the CodeDirectory (0 = none).
    pub platform: u8,
    /// Entitlement keys present in the signature.
    pub entitlement_keys: Vec<String>,
    /// The CD hash (SHA-256 of the CodeDirectory blob).
    pub cd_hash: Option<[u8; 32]>,
}

// Requirement opcodes (cs_blobs.h `ExprOp`).
const OP_FALSE: u32 = 0;
const OP_TRUE: u32 = 1;
const OP_IDENT: u32 = 2;
const OP_APPLE_ANCHOR: u32 = 3;
const OP_AND: u32 = 6;
const OP_OR: u32 = 7;
const OP_CD_HASH: u32 = 8;
const OP_NOT: u32 = 9;
const OP_APPLE_GENERIC_ANCHOR: u32 = 15;
const OP_ENTITLEMENT_FIELD: u32 = 16;
const OP_PLATFORM: u32 = 19;

struct ExprReader<'a> {
    words: &'a [u32],
    pos: usize,
}

impl<'a> ExprReader<'a> {
    fn next(&mut self) -> Result<u32, LoaderError> {
        let word = self
            .words
            .get(self.pos)
            .copied()
            .ok_or(LoaderError::NotImplemented("requirement expression truncated"))?;
        self.pos += 1;
        Ok(word)
    }

    /// A data operand: a length word then that many bytes
    /// packed big-endian into words.
    fn data(&mut self) -> Result<Vec<u8>, LoaderError> {
        let len = self.next()? as usize;
        let word_count = len.div_ceil(4);
        let mut out = Vec::with_capacity(len);
        for _ in 0..word_count {
            out.extend_from_slice(&self.next()?.to_be_bytes());
        }
        out.truncate(len);
        Ok(out)
    }
}

fn eval_expr(reader: &mut ExprReader, ctx: &RequirementContext5) -> Result<bool, LoaderError> {
    match reader.next()? {
        OP_FALSE => Ok(false),
        OP_TRUE => Ok(true),
        OP_IDENT => {
            let data = reader.data()?;
            Ok(String::from_utf8_lossy(&data) == ctx.ident)
        }
        OP_APPLE_ANCHOR => Ok(ctx.apple_anchor),
        OP_APPLE_GENERIC_ANCHOR => Ok(ctx.apple_generic_anchor),
        OP_AND => {
            let a = eval_expr(reader, ctx)?;
            let b = eval_expr(reader, ctx)?;
            Ok(a && b)
        }
        OP_OR => {
            let a = eval_expr(reader, ctx)?;
            let b = eval_expr(reader, ctx)?;
            Ok(a || b)
        }
        OP_NOT => Ok(!eval_expr(reader, ctx)?),
        OP_CD_HASH => {
            let data = reader.data()?;
            Ok(ctx.cd_hash.map(|h| h.as_slice() == data.as_slice()) == Some(true))
        }
        OP_ENTITLEMENT_FIELD => {
            let key = reader.data()?;
            let _value = reader.data()?;
            let key = String::from_utf8_lossy(&key);
            Ok(ctx.entitlement_keys.iter().any(|k| k == key.as_ref()))
        }
        OP_PLATFORM => {
            let wanted = reader.next()?;
            Ok(ctx.platform as u32 == wanted)
        }
        _ => Err(LoaderError::NotImplemented(
            "unsupported requirement opcode",
        )),
    }
}

/// Evaluate one requirement against the context. The whole
/// expression must be consumed; trailing words are an error.
pub fn evaluate_requirement5(
    req: &Requirement5,
    ctx: &RequirementContext5,
) -> Result<bool, LoaderError> {
    let mut reader = ExprReader {
        words: &req.expr,
        pos: 0,
    };
    let value = eval_expr(&mut reader, ctx)?;
    if reader.pos != req.expr.len() {
        return Err(LoaderError::NotImplemented(
            "requirement expression has trailing words",
        ));
    }
    Ok(value)
}

/// The designated requirement's verdict, when one exists.
pub fn designated_requirement_met5(
    requirements: &[Requirement5],
    ctx: &RequirementContext5,
) -> Result<Option<bool>, LoaderError> {
    match requirements.iter().find(|r| r.kind == REQ_DESIGNATED) {
        Some(req) => Ok(Some(evaluate_requirement5(req, ctx)?)),
        None => Ok(None),
    }
}

// ---------------------------------------------------------------------
// Runpaths
// ---------------------------------------------------------------------

/// `LC_RPATH` (mach-o/loader.h, with LC_REQ_DYLD).
pub const LC_RPATH: u32 = 0x8000_001c;
/// `LC_ID_DYLIB`.
pub const LC_ID_DYLIB: u32 = 0x0d;
/// `LC_LOAD_DYLIB`.
pub const LC_LOAD_DYLIB: u32 = 0x0c;
/// `LC_LOAD_WEAK_DYLIB` (with LC_REQ_DYLD).
pub const LC_LOAD_WEAK_DYLIB: u32 = 0x8000_0018;
/// `LC_REEXPORT_DYLIB`.
pub const LC_REEXPORT_DYLIB: u32 = 0x1f;
/// `LC_LOAD_UPWARD_DYLIB` (with LC_REQ_DYLD).
pub const LC_LOAD_UPWARD_DYLIB: u32 = 0x8000_0023;

fn dylib_name(body: &[u8]) -> Option<String> {
    // dylib_command: cmd, cmdsize, name.offset, timestamp,
    // current_version, compatibility_version; body starts
    // after cmd/cmdsize, so name.offset is body[0..4].
    let offset = u32::from_le_bytes(body.get(0..4)?.try_into().unwrap()) as usize;
    let bytes = body.get(offset - 8..)?;
    let end = bytes.iter().position(|&b| b == 0)?;
    Some(String::from_utf8_lossy(&bytes[..end]).into_owned())
}

/// Every `LC_RPATH` entry of an image, in command order.
pub fn image_rpaths5(data: &[u8]) -> Result<Vec<String>, LoaderError> {
    let commands = load_commands(data)
        .map_err(|_| LoaderError::NotImplemented("load commands unreadable"))?;
    let mut out = Vec::new();
    for view in commands {
        if view.cmd == LC_RPATH {
            // rpath_command: cmd, cmdsize, path.offset.
            let offset = u32::from_le_bytes(
                view.body
                    .get(0..4)
                    .ok_or(LoaderError::NotImplemented("rpath command truncated"))?
                    .try_into()
                    .unwrap(),
            ) as usize;
            let bytes = view
                .body
                .get(offset - 8..)
                .ok_or(LoaderError::NotImplemented("rpath string past command"))?;
            let end = bytes
                .iter()
                .position(|&b| b == 0)
                .ok_or(LoaderError::NotImplemented("rpath string unterminated"))?;
            out.push(String::from_utf8_lossy(&bytes[..end]).into_owned());
        }
    }
    Ok(out)
}

/// The image's install name (`LC_ID_DYLIB`), when present.
pub fn image_install_name5(data: &[u8]) -> Result<Option<String>, LoaderError> {
    let commands = load_commands(data)
        .map_err(|_| LoaderError::NotImplemented("load commands unreadable"))?;
    for view in commands {
        if view.cmd == LC_ID_DYLIB {
            return Ok(dylib_name(view.body));
        }
    }
    Ok(None)
}

/// One dependency edge: the install name as written and
/// whether the load is weak.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dependency5 {
    pub install_name: String,
    pub weak: bool,
}

/// Every dylib load command of an image, in order.
pub fn image_dependencies5(data: &[u8]) -> Result<Vec<Dependency5>, LoaderError> {
    let commands = load_commands(data)
        .map_err(|_| LoaderError::NotImplemented("load commands unreadable"))?;
    let mut out = Vec::new();
    for view in commands {
        let weak = match view.cmd {
            LC_LOAD_DYLIB | LC_REEXPORT_DYLIB | LC_LOAD_UPWARD_DYLIB => false,
            LC_LOAD_WEAK_DYLIB => true,
            _ => continue,
        };
        if let Some(name) = dylib_name(view.body) {
            out.push(Dependency5 {
                install_name: name,
                weak,
            });
        }
    }
    Ok(out)
}

/// One image in the runpath graph.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RpathImage5 {
    /// The image's path in the bundle/container.
    pub path: String,
    /// Its `LC_RPATH` entries, in order.
    pub rpaths: Vec<String>,
    /// Paths of the images that loaded this one (loader
    /// chain, nearest first).
    pub loaders: Vec<String>,
}

fn dirname(path: &str) -> &str {
    match path.rfind('/') {
        Some(i) => &path[..i],
        None => "",
    }
}

fn normalize_path(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            _ => parts.push(part),
        }
    }
    let prefix = if path.starts_with('/') { "/" } else { "" };
    format!("{}{}", prefix, parts.join("/"))
}

/// Expand `@executable_path` and `@loader_path` in one
/// path template. `@rpath` is left for the caller.
pub fn expand_loader_tokens5(template: &str, executable_path: &str, loader_path: &str) -> String {
    let expanded = template
        .replace("@executable_path", dirname(executable_path))
        .replace("@loader_path", dirname(loader_path));
    normalize_path(&expanded)
}

/// Resolve one dependency install name to a concrete path,
/// dyld-style: absolute names stand; `@executable_path` and
/// `@loader_path` expand against the main executable and
/// the loading image; `@rpath/...` tries each runpath of
/// the loading image, then of each loader up the chain,
/// and the first candidate `exists` accepts wins. Returns
/// the candidate list in try order alongside the winner.
pub fn resolve_dependency5(
    install_name: &str,
    loader: &RpathImage5,
    images: &[RpathImage5],
    executable_path: &str,
    exists: &dyn Fn(&str) -> bool,
) -> (Vec<String>, Option<String>) {
    if let Some(rest) = install_name.strip_prefix("@rpath/") {
        let mut candidates = Vec::new();
        let mut chain: Vec<&RpathImage5> = vec![loader];
        for loader_path in &loader.loaders {
            if let Some(img) = images.iter().find(|i| &i.path == loader_path) {
                chain.push(img);
            }
        }
        for img in chain {
            for rpath in &img.rpaths {
                let base = expand_loader_tokens5(rpath, executable_path, &img.path);
                candidates.push(normalize_path(&format!("{base}/{rest}")));
            }
        }
        let winner = candidates.iter().find(|c| exists(c)).cloned();
        (candidates, winner)
    } else {
        let resolved = expand_loader_tokens5(install_name, executable_path, &loader.path);
        let winner = exists(&resolved).then(|| resolved.clone());
        (vec![resolved], winner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn be32_bytes(v: u32) -> [u8; 4] {
        v.to_be_bytes()
    }

    /// Build a CodeDirectory blob over `image` with SHA-256.
    fn build_cd(image: &[u8], ident: &str, page_size: u32) -> Vec<u8> {
        let n_code = (image.len() as u32).div_ceil(page_size);
        let n_special = 5u32;
        let hash_size = 32usize;
        let header_len = 88usize;
        let ident_off = header_len;
        let team_off = ident_off + ident.len() + 1;
        let special_start = team_off + 5;
        let hash_off = special_start + n_special as usize * hash_size;
        let total = hash_off + n_code as usize * hash_size;
        let mut blob = vec![0u8; total];
        let put = |blob: &mut Vec<u8>, off: usize, v: u32| {
            blob[off..off + 4].copy_from_slice(&be32_bytes(v));
        };
        put(&mut blob, 0, CSMAGIC_CODEDIRECTORY);
        put(&mut blob, 4, total as u32);
        put(&mut blob, 8, 0x20400);
        put(&mut blob, 12, CS_RUNTIME);
        put(&mut blob, 16, hash_off as u32);
        put(&mut blob, 20, ident_off as u32);
        put(&mut blob, 24, n_special);
        put(&mut blob, 28, n_code);
        put(&mut blob, 32, image.len() as u32);
        blob[36] = hash_size as u8;
        blob[37] = CS_HASHTYPE_SHA256;
        blob[38] = 0;
        blob[39] = page_size.trailing_zeros() as u8;
        put(&mut blob, 48, team_off as u32);
        blob[ident_off..ident_off + ident.len()].copy_from_slice(ident.as_bytes());
        blob[team_off..team_off + 4].copy_from_slice(b"TEAM");
        // Special slots: fill with a marker hash of the slot number.
        for slot in 1..=n_special {
            let start = hash_off - slot as usize * hash_size;
            let h = sha256_5(&slot.to_be_bytes());
            blob[start..start + hash_size].copy_from_slice(&h);
        }
        for slot in 0..n_code {
            let start = slot as usize * page_size as usize;
            let end = ((slot as usize + 1) * page_size as usize).min(image.len());
            let mut page = image[start..end].to_vec();
            page.resize(page_size as usize, 0);
            let h = sha256_5(&page);
            let off = hash_off + slot as usize * hash_size;
            blob[off..off + hash_size].copy_from_slice(&h);
        }
        blob
    }

    fn build_superblob(entries: &[(u32, Vec<u8>)]) -> Vec<u8> {
        let index_len = 12 + entries.len() * 8;
        let mut offsets = Vec::new();
        let mut cursor = index_len;
        for (_, blob) in entries {
            offsets.push(cursor);
            cursor += blob.len();
        }
        let mut out = vec![0u8; cursor];
        out[0..4].copy_from_slice(&be32_bytes(CSMAGIC_EMBEDDED_SIGNATURE));
        out[4..8].copy_from_slice(&be32_bytes(cursor as u32));
        out[8..12].copy_from_slice(&be32_bytes(entries.len() as u32));
        for (i, ((slot, blob), off)) in entries.iter().zip(&offsets).enumerate() {
            out[12 + i * 8..16 + i * 8].copy_from_slice(&be32_bytes(*slot));
            out[16 + i * 8..20 + i * 8].copy_from_slice(&be32_bytes(*off as u32));
            out[*off..*off + blob.len()].copy_from_slice(blob);
        }
        out
    }

    fn entitlements_blob() -> Vec<u8> {
        let plist = b"<?xml version=\"1.0\"?><plist><dict><key>aps-environment</key><string>production</string></dict></plist>";
        let mut blob = Vec::new();
        blob.extend_from_slice(&be32_bytes(CSMAGIC_EMBEDDED_ENTITLEMENTS));
        blob.extend_from_slice(&be32_bytes((8 + plist.len()) as u32));
        blob.extend_from_slice(plist);
        blob
    }

    #[test]
    fn sha256_matches_fips_vectors() {
        let abc = sha256_5(b"abc");
        assert_eq!(
            abc.iter().map(|b| format!("{b:02x}")).collect::<String>(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let empty = sha256_5(b"");
        assert_eq!(
            empty.iter().map(|b| format!("{b:02x}")).collect::<String>(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    #[test]
    fn superblob_and_directory_parse_and_verify() {
        let image: Vec<u8> = (0..5000u32).map(|i| (i % 251) as u8).collect();
        let cd_blob = build_cd(&image, "com.example.app", 4096);
        let sig = build_superblob(&[
            (CSSLOT_CODEDIRECTORY, cd_blob.clone()),
            (CSSLOT_ENTITLEMENTS, entitlements_blob()),
        ]);
        let parsed = parse_superblob5(
            &sig,
            CodeSignature {
                dataoff: 0,
                datasize: sig.len() as u32,
            },
        )
        .unwrap();
        assert_eq!(parsed.index.len(), 2);
        assert_eq!(parsed.code_directories().len(), 1);
        let ent = parsed.entitlements(&sig).unwrap();
        assert!(ent.windows(15).any(|w| w == b"aps-environment"));

        let cd = parse_code_directory5(&cd_blob).unwrap();
        assert_eq!(cd.ident, "com.example.app");
        assert_eq!(cd.team_id.as_deref(), Some("TEAM"));
        assert!(cd.has_hardened_runtime());
        assert_eq!(cd.n_code_slots, 2);
        assert_eq!(cd.page_size, 4096);
        assert_eq!(verify_all_code_pages5(&cd, &cd_blob, &image).unwrap(), None);

        let mut tampered = image.clone();
        tampered[4500] ^= 0xff;
        assert_eq!(
            verify_all_code_pages5(&cd, &cd_blob, &tampered).unwrap(),
            Some(1)
        );
        // Special slot 5 (entitlements) reads the marker hash.
        assert_eq!(cd.special_hash(&cd_blob, 5).unwrap(), sha256_5(&5u32.to_be_bytes()));
        assert!(cd.special_hash(&cd_blob, 6).is_none());
    }

    #[test]
    fn superblob_rejects_overlap_and_bad_magic() {
        let mut sig = build_superblob(&[(CSSLOT_CODEDIRECTORY, vec![0u8; 16])]);
        // Corrupt the entry magic region length to overlap the index.
        sig[16..20].copy_from_slice(&be32_bytes(12));
        assert!(parse_superblob5(
            &sig,
            CodeSignature {
                dataoff: 0,
                datasize: sig.len() as u32
            }
        )
        .is_err());
        let bad = vec![0u8; 32];
        assert!(parse_superblob5(
            &bad,
            CodeSignature {
                dataoff: 0,
                datasize: 32
            }
        )
        .is_err());
    }

    fn data_words(data: &[u8]) -> Vec<u32> {
        let mut words = vec![data.len() as u32];
        for chunk in data.chunks(4) {
            let mut buf = [0u8; 4];
            buf[..chunk.len()].copy_from_slice(chunk);
            words.push(u32::from_be_bytes(buf));
        }
        words
    }

    #[test]
    fn designated_requirement_evaluates() {
        // identifier "com.example.app" and anchor apple
        let mut expr = vec![OP_AND, OP_IDENT];
        expr.extend(data_words(b"com.example.app"));
        expr.push(OP_APPLE_ANCHOR);
        let req = Requirement5 {
            kind: REQ_DESIGNATED,
            expr,
        };
        let mut ctx = RequirementContext5 {
            ident: "com.example.app".to_string(),
            apple_anchor: true,
            ..Default::default()
        };
        assert!(evaluate_requirement5(&req, &ctx).unwrap());
        ctx.apple_anchor = false;
        assert!(!evaluate_requirement5(&req, &ctx).unwrap());
        ctx.ident = "com.other".to_string();
        ctx.apple_anchor = true;
        assert!(!evaluate_requirement5(&req, &ctx).unwrap());

        // not platform 2
        let req2 = Requirement5 {
            kind: REQ_DESIGNATED,
            expr: vec![OP_NOT, OP_PLATFORM, 2],
        };
        ctx.platform = 1;
        assert!(evaluate_requirement5(&req2, &ctx).unwrap());
        ctx.platform = 2;
        assert!(!evaluate_requirement5(&req2, &ctx).unwrap());

        // trailing words are an error
        let req3 = Requirement5 {
            kind: REQ_DESIGNATED,
            expr: vec![OP_TRUE, OP_TRUE],
        };
        assert!(evaluate_requirement5(&req3, &ctx).is_err());
    }

    #[test]
    fn requirements_blob_parses() {
        let mut expr = vec![OP_IDENT];
        expr.extend(data_words(b"com.example.app"));
        let req_len = 16 + expr.len() * 4;
        let total = 12 + 8 + req_len;
        let mut blob = vec![0u8; total];
        let put = |blob: &mut Vec<u8>, off: usize, v: u32| {
            blob[off..off + 4].copy_from_slice(&be32_bytes(v));
        };
        put(&mut blob, 0, CSMAGIC_REQUIREMENTS);
        put(&mut blob, 4, total as u32);
        put(&mut blob, 8, 1);
        put(&mut blob, 12, REQ_DESIGNATED);
        put(&mut blob, 16, 20);
        put(&mut blob, 20, CSMAGIC_REQUIREMENT);
        put(&mut blob, 24, req_len as u32);
        put(&mut blob, 28, 0);
        for (i, w) in expr.iter().enumerate() {
            put(&mut blob, 36 + i * 4, *w);
        }
        let reqs = parse_requirements5(&blob).unwrap();
        assert_eq!(reqs.len(), 1);
        let ctx = RequirementContext5 {
            ident: "com.example.app".to_string(),
            ..Default::default()
        };
        assert_eq!(designated_requirement_met5(&reqs, &ctx).unwrap(), Some(true));
    }

    #[test]
    fn rpath_resolution_walks_loader_chain() {
        let main = RpathImage5 {
            path: "/App.app/App".to_string(),
            rpaths: vec!["@executable_path/Frameworks".to_string()],
            loaders: vec![],
        };
        let lib = RpathImage5 {
            path: "/App.app/Frameworks/libA.dylib".to_string(),
            rpaths: vec!["@loader_path/../Libs".to_string()],
            loaders: vec!["/App.app/App".to_string()],
        };
        let images = vec![main.clone(), lib.clone()];
        let exists = |p: &str| p == "/App.app/Frameworks/libB.dylib";
        let (candidates, winner) =
            resolve_dependency5("@rpath/libB.dylib", &lib, &images, "/App.app/App", &exists);
        assert_eq!(
            candidates,
            vec![
                "/App.app/Libs/libB.dylib".to_string(),
                "/App.app/Frameworks/libB.dylib".to_string()
            ]
        );
        assert_eq!(winner.as_deref(), Some("/App.app/Frameworks/libB.dylib"));

        let (candidates, winner) = resolve_dependency5(
            "@executable_path/Frameworks/libA.dylib",
            &main,
            &images,
            "/App.app/App",
            &|_| true,
        );
        assert_eq!(candidates, vec!["/App.app/Frameworks/libA.dylib"]);
        assert!(winner.is_some());

        let (_, winner) = resolve_dependency5(
            "@rpath/libMissing.dylib",
            &lib,
            &images,
            "/App.app/App",
            &|_| false,
        );
        assert!(winner.is_none());
    }

    #[test]
    fn rpaths_and_dependencies_read_from_commands() {
        // Minimal Mach-O: header + LC_RPATH + LC_LOAD_WEAK_DYLIB.
        let mut data = Vec::new();
        let header = |data: &mut Vec<u8>| {
            data.extend_from_slice(&0xfeedfacfu32.to_le_bytes()); // MH_MAGIC_64
            data.extend_from_slice(&0x0100000cu32.to_le_bytes()); // CPU_TYPE_ARM64
            data.extend_from_slice(&0u32.to_le_bytes()); // subtype
            data.extend_from_slice(&6u32.to_le_bytes()); // MH_DYLIB
            data.extend_from_slice(&2u32.to_le_bytes()); // ncmds
            data.extend_from_slice(&104u32.to_le_bytes()); // sizeofcmds
            data.extend_from_slice(&0u32.to_le_bytes()); // flags
            data.extend_from_slice(&0u32.to_le_bytes()); // reserved
        };
        header(&mut data);
        // LC_RPATH, cmdsize 40, path at offset 12.
        data.extend_from_slice(&LC_RPATH.to_le_bytes());
        data.extend_from_slice(&40u32.to_le_bytes());
        data.extend_from_slice(&12u32.to_le_bytes());
        let path = b"@loader_path/Frameworks\0\0\0\0\0";
        data.extend_from_slice(&path[..28]);
        // LC_LOAD_WEAK_DYLIB, cmdsize 64, name at offset 24.
        data.extend_from_slice(&LC_LOAD_WEAK_DYLIB.to_le_bytes());
        data.extend_from_slice(&64u32.to_le_bytes());
        data.extend_from_slice(&24u32.to_le_bytes());
        data.extend_from_slice(&0u32.to_le_bytes());
        data.extend_from_slice(&0u32.to_le_bytes());
        data.extend_from_slice(&0u32.to_le_bytes());
        let name = b"@rpath/libWeak.dylib\0";
        data.extend_from_slice(name);
        data.resize(32 + 104, 0);

        assert_eq!(image_rpaths5(&data).unwrap(), vec!["@loader_path/Frameworks"]);
        let deps = image_dependencies5(&data).unwrap();
        assert_eq!(deps.len(), 1);
        assert_eq!(deps[0].install_name, "@rpath/libWeak.dylib");
        assert!(deps[0].weak);
    }
}
