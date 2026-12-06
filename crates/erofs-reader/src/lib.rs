//! A minimal read-only EROFS reader.
//!
//! The guest system image is packed as EROFS (see the P3 packaging
//! work), and the bridge must read framework dylibs out of the packed
//! image without a kernel mount. This crate parses just enough of
//! the EROFS on-disk format to list and extract regular files from
//! an in-memory image.
//!
//! Supported images are the ones our packer produces:
//! `mkfs.erofs -b4096 -x-1 -T 0 --all-root -U <fixed uuid>` with no
//! compression. Concretely, this reader handles:
//!
//! * the superblock at byte offset 1024,
//! * compact (32-byte) and extended (64-byte) inodes, located at
//!   `meta_blkaddr * block_size + nid * 32`,
//! * data layout 0 (flat plain: file data in whole blocks) and
//!   layout 2 (flat inline: whole blocks plus a tail packed inline
//!   after the inode and its xattr area),
//! * directory blocks of 12-byte dirents whose names are packed
//!   after the dirent array and are not NUL-terminated (the last
//!   name in a full block is NUL-padded to the block end).
//!
//! Layout values were verified empirically against images produced
//! by erofs-utils 1.7.1 and cross-checked with `dump.erofs`:
//! 0 = flat plain, 1 = legacy compression, 2 = flat inline,
//! 3 = compression, 4 = chunk-based. The layout is bits 1..=3 of
//! `i_format`; bit 0 is the inode version (0 = compact,
//! 1 = extended). Compression and chunk-based layouts are rejected
//! per-inode with [`ErofsError::UnsupportedLayout`].
//!
//! The inline xattr area size is `0` when `i_xattr_icount` is 0 and
//! `12 + (i_xattr_icount - 1) * 4` otherwise (verified against an
//! image with inline xattrs, where `dump.erofs` reported the same
//! xattr size). Inline file data starts after the inode plus this
//! area, inside the same metadata block.
//!
//! Deliberate choices and limits:
//!
//! * The superblock checksum is not verified.
//! * Symlinks are readable: [`ErofsImage::read_file`] on a symlink
//!   returns its target path bytes. Symlinks are not included in
//!   [`ErofsImage::list_files`], which lists regular files only.
//!   Hardlinks need no special handling: each directory entry
//!   pointing at the shared inode is listed and readable.
//! * Special files (devices, fifos, sockets) exist for
//!   [`ErofsImage::exists`] but [`ErofsImage::read_file`] rejects
//!   them with [`ErofsError::NotAFile`].
//! * Directory entry names must be valid UTF-8 and contain no `/`
//!   or NUL; anything else is [`ErofsError::Corrupt`].
//! * Images with extra devices (device table) are rejected, since
//!   part of the data would live outside this byte buffer.
//!   Compression-related incompatibility features are accepted at
//!   open time and enforced per-inode via the data layout, so an
//!   uncompressed file inside such an image still reads.
//! * Malformed input never panics: every offset is bounds-checked
//!   and reported as a typed [`ErofsError`].

use std::fmt;

/// EROFS superblock magic, stored little-endian at offset 1024.
const EROFS_MAGIC: u32 = 0xE0F5_E1E2;
/// Byte offset of the superblock within the image.
const SUPERBLOCK_OFFSET: u64 = 1024;
/// Size of the fixed part of the superblock.
const SUPERBLOCK_SIZE: u64 = 128;
/// On-disk inode slot size; inode `nid` lives at `meta + nid * 32`.
const INODE_SLOT_SIZE: u64 = 32;
/// Compact inode size in bytes.
const COMPACT_INODE_SIZE: u64 = 32;
/// Extended inode size in bytes.
const EXTENDED_INODE_SIZE: u64 = 64;
/// Directory entry size in bytes (`nid` u64, `nameoff` u16,
/// `file_type` u8, reserved u8).
const DIRENT_SIZE: usize = 12;
/// Sentinel `raw_blkaddr` meaning "no data blocks".
const NO_BLOCK: u32 = u32::MAX;

/// Data layout 0: file data stored in whole blocks only.
const LAYOUT_FLAT_PLAIN: u8 = 0;
/// Data layout 2: whole blocks plus an inline tail after the inode.
const LAYOUT_FLAT_INLINE: u8 = 2;

/// Incompatibility feature bit: LZ4 zero padding.
const INCOMPAT_LZ4_0PADDING: u32 = 0x1;
/// Incompatibility feature bit: compression configs present.
const INCOMPAT_COMPR_CFGS: u32 = 0x2;
/// Incompatibility feature bit: chunk-based files present.
const INCOMPAT_CHUNKED_FILE: u32 = 0x4;
/// Incompatibility feature bit: device table (extra devices).
const INCOMPAT_DEVICE_TABLE: u32 = 0x8;
/// Incompatibility feature bit: compressed tail packing.
const INCOMPAT_ZTAILPACKING: u32 = 0x10;
/// Incompatibility feature bit: fragment inode for compressed tails.
const INCOMPAT_FRAGMENTS: u32 = 0x20;
/// Incompatibility feature bit: xattr name prefixes.
const INCOMPAT_XATTR_PREFIXES: u32 = 0x40;
/// All incompatibility bits this reader knows how to reason about.
const INCOMPAT_KNOWN: u32 = INCOMPAT_LZ4_0PADDING
    | INCOMPAT_COMPR_CFGS
    | INCOMPAT_CHUNKED_FILE
    | INCOMPAT_DEVICE_TABLE
    | INCOMPAT_ZTAILPACKING
    | INCOMPAT_FRAGMENTS
    | INCOMPAT_XATTR_PREFIXES;

/// Maximum directory nesting depth accepted while walking.
const MAX_DEPTH: usize = 512;

/// Errors returned by the EROFS reader.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ErofsError {
    /// The bytes are not an EROFS image (bad superblock magic).
    NotErofs,
    /// The image ends before data the superblock or an inode
    /// points at.
    Truncated,
    /// An inode's own metadata is invalid (unknown file type,
    /// reserved format bits, inline tail escaping its block, ...).
    BadInode,
    /// The inode uses a data layout this reader does not support
    /// (1 = legacy compression, 3 = compression, 4 = chunk-based).
    UnsupportedLayout(u8),
    /// No entry exists at the requested path.
    NotFound,
    /// The path exists but is not a readable file (directory or
    /// special file).
    NotAFile,
    /// The image is structurally inconsistent.
    Corrupt(String),
}

impl fmt::Display for ErofsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ErofsError::NotErofs => write!(f, "not an EROFS image"),
            ErofsError::Truncated => write!(f, "EROFS image is truncated"),
            ErofsError::BadInode => write!(f, "invalid EROFS inode"),
            ErofsError::UnsupportedLayout(layout) => {
                write!(f, "unsupported EROFS data layout {layout}")
            }
            ErofsError::NotFound => write!(f, "path not found in EROFS image"),
            ErofsError::NotAFile => write!(f, "path is not a regular file"),
            ErofsError::Corrupt(reason) => write!(f, "corrupt EROFS image: {reason}"),
        }
    }
}

impl std::error::Error for ErofsError {}

/// Returns `true` when `bytes` carries the EROFS superblock magic
/// at offset 1024. This only checks the magic; use
/// [`ErofsImage::open`] to validate the image.
pub fn is_erofs(bytes: &[u8]) -> bool {
    match bytes.get(1024..1028) {
        Some(raw) => u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]) == EROFS_MAGIC,
        None => false,
    }
}

/// What kind of filesystem object an inode describes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InodeKind {
    Regular,
    Directory,
    Symlink,
    Special,
}

/// A parsed inode.
#[derive(Debug, Clone)]
struct Inode {
    kind: InodeKind,
    size: u64,
    datalayout: u8,
    xattr_icount: u16,
    raw_blkaddr: u32,
    /// Byte offset of the inode within the image.
    offset: u64,
    /// On-disk inode size (32 compact, 64 extended).
    on_disk_size: u64,
}

/// One parsed directory entry.
#[derive(Debug, Clone)]
struct DirEntry {
    nid: u64,
    name: String,
}

/// An opened EROFS image held in memory.
#[derive(Debug)]
pub struct ErofsImage {
    bytes: Vec<u8>,
    block_size: u64,
    /// Byte offset where inode slots start (`meta_blkaddr * block_size`).
    meta_start: u64,
    root_nid: u64,
}

impl ErofsImage {
    /// Opens an EROFS image from its raw bytes.
    ///
    /// Validates the superblock (magic, block size, feature flags,
    /// declared block count against the buffer length) and checks
    /// that the root inode parses as a directory. File data is
    /// validated lazily on read.
    pub fn open(bytes: Vec<u8>) -> Result<Self, ErofsError> {
        let len = bytes.len() as u64;
        if len < SUPERBLOCK_OFFSET + 4 {
            return Err(ErofsError::Truncated);
        }
        if !is_erofs(&bytes) {
            return Err(ErofsError::NotErofs);
        }
        if len < SUPERBLOCK_OFFSET + SUPERBLOCK_SIZE {
            return Err(ErofsError::Truncated);
        }

        let sb = SUPERBLOCK_OFFSET;
        let blkszbits = u8_at(&bytes, sb + 12)?;
        if !(9..=16).contains(&blkszbits) {
            return Err(ErofsError::Corrupt(format!(
                "implausible block size bits {blkszbits}"
            )));
        }
        let block_size: u64 = 1 << blkszbits;

        let sb_extslots = u8_at(&bytes, sb + 13)? as u64;
        let sb_total = SUPERBLOCK_OFFSET + SUPERBLOCK_SIZE + sb_extslots * 16;
        if sb_total > len {
            return Err(ErofsError::Truncated);
        }

        let root_nid = u16_at(&bytes, sb + 14)? as u64;
        let inos = u64_at(&bytes, sb + 16)?;
        if inos == 0 {
            return Err(ErofsError::Corrupt("superblock declares zero inodes".into()));
        }
        let blocks = u32_at(&bytes, sb + 36)? as u64;
        if blocks == 0 {
            return Err(ErofsError::Corrupt("superblock declares zero blocks".into()));
        }
        let declared_len = blocks
            .checked_mul(block_size)
            .ok_or_else(|| ErofsError::Corrupt("block count overflow".into()))?;
        if declared_len > len {
            return Err(ErofsError::Truncated);
        }

        let meta_blkaddr = u32_at(&bytes, sb + 40)? as u64;
        let meta_start = meta_blkaddr
            .checked_mul(block_size)
            .ok_or_else(|| ErofsError::Corrupt("metadata offset overflow".into()))?;
        if meta_start > len {
            return Err(ErofsError::Truncated);
        }

        let incompat = u32_at(&bytes, sb + 80)?;
        if incompat & !INCOMPAT_KNOWN != 0 {
            return Err(ErofsError::Corrupt(format!(
                "unknown incompatibility features {incompat:#x}"
            )));
        }
        let extra_devices = u16_at(&bytes, sb + 86)?;
        if incompat & INCOMPAT_DEVICE_TABLE != 0 || extra_devices > 0 {
            return Err(ErofsError::Corrupt(
                "images with extra devices are not supported".into(),
            ));
        }

        let dirblkbits = u8_at(&bytes, sb + 90)?;
        if dirblkbits != 0 && dirblkbits != blkszbits {
            return Err(ErofsError::Corrupt(format!(
                "unsupported directory block size bits {dirblkbits}"
            )));
        }

        let image = ErofsImage {
            bytes,
            block_size,
            meta_start,
            root_nid,
        };
        let root = image.parse_inode(root_nid)?;
        if root.kind != InodeKind::Directory {
            return Err(ErofsError::BadInode);
        }
        Ok(image)
    }

    /// Lists every regular-file path in the image, `/`-separated
    /// with no leading slash, sorted. Directories, symlinks, and
    /// special files are not listed.
    pub fn list_files(&self) -> Result<Vec<String>, ErofsError> {
        let mut out = Vec::new();
        let mut ancestors: Vec<u64> = Vec::new();
        self.walk_dir(self.root_nid, "", &mut ancestors, 0, &mut out)?;
        out.sort();
        Ok(out)
    }

    /// Reads the file at `path` and returns its exact contents.
    ///
    /// `path` may be written with or without a leading `/`;
    /// empty and `.` components are ignored. A `..` component, a
    /// missing component, or a non-directory intermediate component
    /// yields [`ErofsError::NotFound`]. Reading a directory or a
    /// special file yields [`ErofsError::NotAFile`]. Reading a
    /// symlink returns its target path bytes.
    pub fn read_file(&self, path: &str) -> Result<Vec<u8>, ErofsError> {
        let inode = self.resolve(path)?;
        match inode.kind {
            InodeKind::Regular | InodeKind::Symlink => self.inode_data(&inode),
            InodeKind::Directory | InodeKind::Special => Err(ErofsError::NotAFile),
        }
    }

    /// Returns `true` when `path` resolves to any entry (file,
    /// directory, symlink, or special file). The empty path and
    /// `/` name the root directory. This is best-effort: it also
    /// returns `false` when resolution fails because the image is
    /// corrupt; use [`ErofsImage::read_file`] or
    /// [`ErofsImage::list_files`] for typed errors.
    pub fn exists(&self, path: &str) -> bool {
        self.resolve(path).is_ok()
    }

    /// Parses the inode with the given `nid`.
    fn parse_inode(&self, nid: u64) -> Result<Inode, ErofsError> {
        let offset = nid
            .checked_mul(INODE_SLOT_SIZE)
            .and_then(|slots| self.meta_start.checked_add(slots))
            .ok_or_else(|| ErofsError::Corrupt("inode offset overflow".into()))?;
        let len = self.bytes.len() as u64;
        if offset + COMPACT_INODE_SIZE > len {
            return Err(ErofsError::Truncated);
        }

        let format = u16_at(&self.bytes, offset)?;
        if format >> 4 != 0 {
            return Err(ErofsError::BadInode);
        }
        let extended = format & 1 == 1;
        let datalayout = ((format >> 1) & 0x7) as u8;
        let xattr_icount = u16_at(&self.bytes, offset + 2)?;
        let mode = u16_at(&self.bytes, offset + 4)?;
        let kind = match mode & 0o170000 {
            0o100000 => InodeKind::Regular,
            0o040000 => InodeKind::Directory,
            0o120000 => InodeKind::Symlink,
            0o020000 | 0o060000 | 0o010000 | 0o140000 => InodeKind::Special,
            _ => return Err(ErofsError::BadInode),
        };

        let (size, on_disk_size) = if extended {
            if offset + EXTENDED_INODE_SIZE > len {
                return Err(ErofsError::Truncated);
            }
            (u64_at(&self.bytes, offset + 8)?, EXTENDED_INODE_SIZE)
        } else {
            (u32_at(&self.bytes, offset + 8)? as u64, COMPACT_INODE_SIZE)
        };
        let raw_blkaddr = u32_at(&self.bytes, offset + 16)?;

        Ok(Inode {
            kind,
            size,
            datalayout,
            xattr_icount,
            raw_blkaddr,
            offset,
            on_disk_size,
        })
    }

    /// Returns the inode's data bytes (file contents, symlink
    /// target, or raw directory blocks) at exactly `inode.size`
    /// bytes.
    fn inode_data(&self, inode: &Inode) -> Result<Vec<u8>, ErofsError> {
        let len = self.bytes.len() as u64;
        match inode.datalayout {
            LAYOUT_FLAT_PLAIN => {
                if inode.size == 0 {
                    return Ok(Vec::new());
                }
                if inode.raw_blkaddr == NO_BLOCK {
                    return Err(ErofsError::BadInode);
                }
                let start = (inode.raw_blkaddr as u64)
                    .checked_mul(self.block_size)
                    .ok_or_else(|| ErofsError::Corrupt("data offset overflow".into()))?;
                let end = start
                    .checked_add(inode.size)
                    .ok_or_else(|| ErofsError::Corrupt("data offset overflow".into()))?;
                if end > len {
                    return Err(ErofsError::Truncated);
                }
                Ok(self.bytes[to_usize(start)?..to_usize(end)?].to_vec())
            }
            LAYOUT_FLAT_INLINE => {
                let full_blocks = inode.size / self.block_size;
                let tail_len = inode.size % self.block_size;

                let xattr_skip: u64 = if inode.xattr_icount == 0 {
                    0
                } else {
                    12 + (inode.xattr_icount as u64 - 1) * 4
                };
                let tail_start = inode
                    .offset
                    .checked_add(inode.on_disk_size)
                    .and_then(|v| v.checked_add(xattr_skip))
                    .ok_or_else(|| ErofsError::Corrupt("inline offset overflow".into()))?;
                let tail_end = tail_start
                    .checked_add(tail_len)
                    .ok_or_else(|| ErofsError::Corrupt("inline offset overflow".into()))?;
                if tail_end > len {
                    return Err(ErofsError::Truncated);
                }
                // Inline data lives in the metadata block holding
                // the inode; a tail escaping that block means the
                // inode metadata is inconsistent.
                let block_end = (inode.offset / self.block_size + 1) * self.block_size;
                if tail_start > block_end || tail_end > block_end {
                    return Err(ErofsError::BadInode);
                }

                let mut out = Vec::with_capacity(to_usize(inode.size)?);
                if full_blocks > 0 {
                    if inode.raw_blkaddr == NO_BLOCK {
                        return Err(ErofsError::BadInode);
                    }
                    let start = (inode.raw_blkaddr as u64)
                        .checked_mul(self.block_size)
                        .ok_or_else(|| ErofsError::Corrupt("data offset overflow".into()))?;
                    let data_len = full_blocks * self.block_size;
                    let end = start
                        .checked_add(data_len)
                        .ok_or_else(|| ErofsError::Corrupt("data offset overflow".into()))?;
                    if end > len {
                        return Err(ErofsError::Truncated);
                    }
                    out.extend_from_slice(&self.bytes[to_usize(start)?..to_usize(end)?]);
                }
                out.extend_from_slice(&self.bytes[to_usize(tail_start)?..to_usize(tail_end)?]);
                Ok(out)
            }
            other => Err(ErofsError::UnsupportedLayout(other)),
        }
    }

    /// Parses all entries of a directory inode (including `.` and
    /// `..` when present).
    fn read_dir(&self, inode: &Inode) -> Result<Vec<DirEntry>, ErofsError> {
        if inode.kind != InodeKind::Directory {
            return Err(ErofsError::BadInode);
        }
        let data = self.inode_data(inode)?;
        let block_size = to_usize(self.block_size)?;
        let mut entries = Vec::new();
        for block in data.chunks(block_size) {
            parse_dir_block(block, &mut entries)?;
        }
        Ok(entries)
    }

    /// Resolves a `/`-separated path to its inode.
    fn resolve(&self, path: &str) -> Result<Inode, ErofsError> {
        let mut current = self.parse_inode(self.root_nid)?;
        for component in path.split('/') {
            if component.is_empty() || component == "." {
                continue;
            }
            if component == ".." {
                return Err(ErofsError::NotFound);
            }
            if current.kind != InodeKind::Directory {
                return Err(ErofsError::NotFound);
            }
            let entries = self.read_dir(&current)?;
            let entry = entries
                .iter()
                .find(|entry| entry.name == component)
                .ok_or(ErofsError::NotFound)?;
            current = self.parse_inode(entry.nid)?;
        }
        Ok(current)
    }

    /// Recursive directory walk collecting regular-file paths.
    fn walk_dir(
        &self,
        nid: u64,
        prefix: &str,
        ancestors: &mut Vec<u64>,
        depth: usize,
        out: &mut Vec<String>,
    ) -> Result<(), ErofsError> {
        if depth > MAX_DEPTH {
            return Err(ErofsError::Corrupt("directory nesting too deep".into()));
        }
        if ancestors.contains(&nid) {
            return Err(ErofsError::Corrupt("directory loop".into()));
        }
        let inode = self.parse_inode(nid)?;
        if inode.kind != InodeKind::Directory {
            return Err(ErofsError::BadInode);
        }
        ancestors.push(nid);
        let result = self.walk_entries(&inode, prefix, ancestors, depth, out);
        ancestors.pop();
        result
    }

    fn walk_entries(
        &self,
        inode: &Inode,
        prefix: &str,
        ancestors: &mut Vec<u64>,
        depth: usize,
        out: &mut Vec<String>,
    ) -> Result<(), ErofsError> {
        let entries = self.read_dir(inode)?;
        for entry in entries {
            if entry.name == "." || entry.name == ".." {
                continue;
            }
            let child = self.parse_inode(entry.nid)?;
            let path = if prefix.is_empty() {
                entry.name.clone()
            } else {
                format!("{prefix}/{}", entry.name)
            };
            match child.kind {
                InodeKind::Regular => out.push(path),
                InodeKind::Directory => {
                    self.walk_dir(entry.nid, &path, ancestors, depth + 1, out)?;
                }
                InodeKind::Symlink | InodeKind::Special => {}
            }
        }
        Ok(())
    }
}

/// Parses one directory block, appending its entries.
///
/// `block` is exactly the valid bytes of the block: a full
/// `block_size` slice for full blocks, or the tail length for the
/// final partial block of an inline directory.
fn parse_dir_block(block: &[u8], entries: &mut Vec<DirEntry>) -> Result<(), ErofsError> {
    if block.is_empty() {
        return Ok(());
    }
    if block.len() < DIRENT_SIZE {
        return Err(ErofsError::Corrupt("directory block too short".into()));
    }
    let first_nameoff = u16_at(block, 8)? as usize;
    if first_nameoff < DIRENT_SIZE || first_nameoff % DIRENT_SIZE != 0 {
        return Err(ErofsError::Corrupt(format!(
            "invalid first dirent nameoff {first_nameoff}"
        )));
    }
    if first_nameoff > block.len() {
        return Err(ErofsError::Corrupt(
            "dirent array extends past directory block".into(),
        ));
    }
    let count = first_nameoff / DIRENT_SIZE;

    let mut nameoffs: Vec<usize> = Vec::with_capacity(count);
    for i in 0..count {
        let base = (i * DIRENT_SIZE) as u64;
        let nameoff = u16_at(block, base + 8)? as usize;
        if nameoff < first_nameoff || nameoff > block.len() {
            return Err(ErofsError::Corrupt(format!(
                "dirent nameoff {nameoff} out of range"
            )));
        }
        if let Some(&prev) = nameoffs.last() {
            if nameoff < prev {
                return Err(ErofsError::Corrupt("dirent nameoff not monotonic".into()));
            }
        }
        nameoffs.push(nameoff);
    }

    for i in 0..count {
        let base = (i * DIRENT_SIZE) as u64;
        let nid = u64_at(block, base)?;
        let start = nameoffs[i];
        let end = if i + 1 < count { nameoffs[i + 1] } else { block.len() };
        if end < start {
            return Err(ErofsError::Corrupt("dirent name range inverted".into()));
        }
        let mut raw = &block[start..end];
        if i + 1 == count {
            // The last name in a full block is NUL-padded to the
            // block end; names cannot contain NUL, so trim it.
            while let Some((&0, rest)) = raw.split_last() {
                raw = rest;
            }
        }
        if raw.is_empty() || raw.contains(&0) || raw.contains(&b'/') {
            return Err(ErofsError::Corrupt("invalid directory entry name".into()));
        }
        let name = String::from_utf8(raw.to_vec())
            .map_err(|_| ErofsError::Corrupt("directory entry name is not UTF-8".into()))?;
        entries.push(DirEntry { nid, name });
    }
    Ok(())
}

fn to_usize(value: u64) -> Result<usize, ErofsError> {
    usize::try_from(value).map_err(|_| ErofsError::Corrupt("offset does not fit usize".into()))
}

fn slice_at(bytes: &[u8], offset: u64, len: usize) -> Result<&[u8], ErofsError> {
    let start = to_usize(offset)?;
    let end = start
        .checked_add(len)
        .ok_or_else(|| ErofsError::Corrupt("offset overflow".into()))?;
    bytes.get(start..end).ok_or(ErofsError::Truncated)
}

fn u8_at(bytes: &[u8], offset: u64) -> Result<u8, ErofsError> {
    Ok(slice_at(bytes, offset, 1)?[0])
}

fn u16_at(bytes: &[u8], offset: u64) -> Result<u16, ErofsError> {
    let raw = slice_at(bytes, offset, 2)?;
    Ok(u16::from_le_bytes([raw[0], raw[1]]))
}

fn u32_at(bytes: &[u8], offset: u64) -> Result<u32, ErofsError> {
    let raw = slice_at(bytes, offset, 4)?;
    Ok(u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]))
}

fn u64_at(bytes: &[u8], offset: u64) -> Result<u64, ErofsError> {
    let raw = slice_at(bytes, offset, 8)?;
    Ok(u64::from_le_bytes([
        raw[0], raw[1], raw[2], raw[3], raw[4], raw[5], raw[6], raw[7],
    ]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image_with_magic(len: usize) -> Vec<u8> {
        let mut bytes = vec![0u8; len];
        if len >= 1028 {
            bytes[1024..1028].copy_from_slice(&EROFS_MAGIC.to_le_bytes());
        }
        bytes
    }

    #[test]
    fn is_erofs_rejects_garbage() {
        assert!(!is_erofs(&[]));
        assert!(!is_erofs(&[0u8; 100]));
        assert!(!is_erofs(&[0xABu8; 8192]));
        assert!(!is_erofs(b"not an erofs image at all, just text"));
    }

    #[test]
    fn is_erofs_accepts_magic() {
        assert!(is_erofs(&image_with_magic(2048)));
        // Magic alone is not a valid image; open must still fail.
        assert!(!is_erofs(&image_with_magic(1027)));
    }

    #[test]
    fn open_rejects_non_erofs() {
        assert_eq!(
            ErofsImage::open(vec![0u8; 8192]).unwrap_err(),
            ErofsError::NotErofs
        );
    }

    #[test]
    fn open_rejects_truncated() {
        // Too short to hold the magic.
        assert_eq!(
            ErofsImage::open(vec![0u8; 100]).unwrap_err(),
            ErofsError::Truncated
        );
        // Magic present, superblock cut off.
        assert_eq!(
            ErofsImage::open(image_with_magic(1100)).unwrap_err(),
            ErofsError::Truncated
        );
    }

    #[test]
    fn open_rejects_implausible_superblock() {
        // Magic present but block-size bits are zero.
        assert!(matches!(
            ErofsImage::open(image_with_magic(8192)).unwrap_err(),
            ErofsError::Corrupt(_)
        ));
    }

    #[test]
    fn malformed_input_never_panics() {
        // Deterministic pseudo-random fuzz: images with the magic
        // stamped in and random superblock/inode bytes must yield
        // typed errors (or, rarely, a readable empty image), never
        // a panic.
        let mut state: u64 = 0x853c_49e6_748f_ea9b;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        for _ in 0..300 {
            let len = (next() % 16384) as usize;
            let mut bytes: Vec<u8> = (0..len).map(|_| (next() & 0xff) as u8).collect();
            if len >= 1028 {
                bytes[1024..1028].copy_from_slice(&EROFS_MAGIC.to_le_bytes());
            }
            if let Ok(image) = ErofsImage::open(bytes) {
                let _ = image.list_files();
                let _ = image.read_file("a/b/c");
                let _ = image.read_file("");
                let _ = image.exists("x");
                let _ = image.exists("");
            }
        }
    }
}
