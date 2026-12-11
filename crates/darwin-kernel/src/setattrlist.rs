//! `setattrlist` / `fsetattrlist` / `setattrlistat`
//! (syscalls 221, 229, 524) with XNU semantics, from the
//! round 21 oracle (`docs/reference/idroid.md`, iDroid
//! #147) checked against XNU's `setattrlist_internal`
//! and `vnode_authattr` (xnu-8796).
//!
//! Order, as in XNU: the file is found and held first,
//! then the attribute list is validated, the buffer is
//! unpacked, the caller is authorized for the whole
//! request, and only then is anything changed. A failure
//! at any step changes nothing.
//!
//! What is kept: owner, group, mode (masked to `07777`),
//! flags, access and modification time. Validated then
//! dropped, because this runtime has no home for them
//! (XNU's `vnode_setattr` drops the same fields on a
//! filesystem without them): creation/backup/added time,
//! Finder info, ACLs, the script encoding, owner/group
//! UUIDs, and the data-protection class. Change time is
//! unpacked and quietly ignored, as XNU does. Setting a
//! volume name is `ENOTSUP`; `ATTR_FILE_DEVTYPE` is
//! `EINVAL`.
//!
//! Restricted lookups (`FSOPT_NOFOLLOW_ANY`,
//! `FSOPT_RESOLVE_BENEATH`) are refused `ENOTSUP` before
//! any lookup: a guest path is resolved per operation
//! here, so the restriction cannot be held until the
//! change, and refusing beats answering as if it held.
//!
//! Authorization follows `vnode_authattr` collapsed onto
//! this runtime's credential model (no ACLs): mode,
//! flags, group and ACL changes need ownership
//! (`WRITE_SECURITY`, denied as `EACCES`); illegal flag
//! bits and set-id violations are `EPERM`; owner changes
//! are superuser-only in effect (a non-superuser change
//! to a third party is `EPERM`, taking ownership is
//! `EACCES`); group changes need membership in the
//! target group (`EPERM`) and ownership (`EACCES`);
//! times need ownership, or `FSOPT_UTIMES_NULL` on a
//! writable file. Unchanged mode/owner/group/flags
//! values need no rights. An owner or group in the
//! request without a mode strips the set-id bits.
//! Immutable/append-only flags block every other change
//! unless the same call changes one of those flags.

use crate::files::{FileAttrs, GuestFdTable, HeldTarget};
use crate::DarwinError;

// Errnos (Darwin values).
const EPERM: i32 = 1;
const EACCES: i32 = 13;
const EINVAL: i32 = 22;
const ENOMEM: i32 = 12;
const ENOTSUP: i32 = 45;
const ENAMETOOLONG: i32 = 63;

fn errno(call: &'static str, errno: i32) -> DarwinError {
    DarwinError::SystemCall { call, errno }
}

/// `struct attrlist` (`sys/attr.h`): a bitmap count, a
/// reserved halfword, then the five attribute groups.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AttrList {
    pub bitmapcount: u16,
    pub commonattr: u32,
    pub volattr: u32,
    pub dirattr: u32,
    pub fileattr: u32,
    pub forkattr: u32,
}

impl AttrList {
    /// Guest-memory size of `struct attrlist`.
    pub const GUEST_SIZE: usize = 24;

    /// Parse the 24 guest bytes, or None when fewer are
    /// available.
    pub fn from_guest_bytes(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < Self::GUEST_SIZE {
            return None;
        }
        let u32_at = |off: usize| u32::from_le_bytes(bytes[off..off + 4].try_into().unwrap());
        Some(Self {
            bitmapcount: u16::from_le_bytes(bytes[0..2].try_into().unwrap()),
            commonattr: u32_at(4),
            volattr: u32_at(8),
            dirattr: u32_at(12),
            fileattr: u32_at(16),
            forkattr: u32_at(20),
        })
    }

    /// Serialize to the 24 guest bytes.
    pub fn to_guest_bytes(&self) -> [u8; Self::GUEST_SIZE] {
        let mut out = [0u8; Self::GUEST_SIZE];
        out[0..2].copy_from_slice(&self.bitmapcount.to_le_bytes());
        out[4..8].copy_from_slice(&self.commonattr.to_le_bytes());
        out[8..12].copy_from_slice(&self.volattr.to_le_bytes());
        out[12..16].copy_from_slice(&self.dirattr.to_le_bytes());
        out[16..20].copy_from_slice(&self.fileattr.to_le_bytes());
        out[20..24].copy_from_slice(&self.forkattr.to_le_bytes());
        out
    }
}

// Attribute bits (`sys/attr.h`).
pub const ATTR_CMN_SCRIPT: u32 = 0x0000_0100;
pub const ATTR_CMN_CRTIME: u32 = 0x0000_0200;
pub const ATTR_CMN_MODTIME: u32 = 0x0000_0400;
pub const ATTR_CMN_CHGTIME: u32 = 0x0000_0800;
pub const ATTR_CMN_ACCTIME: u32 = 0x0000_1000;
pub const ATTR_CMN_BKUPTIME: u32 = 0x0000_2000;
pub const ATTR_CMN_FNDRINFO: u32 = 0x0000_4000;
pub const ATTR_CMN_OWNERID: u32 = 0x0000_8000;
pub const ATTR_CMN_GRPID: u32 = 0x0001_0000;
pub const ATTR_CMN_ACCESSMASK: u32 = 0x0002_0000;
pub const ATTR_CMN_FLAGS: u32 = 0x0004_0000;
pub const ATTR_CMN_EXTENDED_SECURITY: u32 = 0x0040_0000;
pub const ATTR_CMN_UUID: u32 = 0x0080_0000;
pub const ATTR_CMN_GRPUUID: u32 = 0x0100_0000;
pub const ATTR_CMN_ADDEDTIME: u32 = 0x1000_0000;
pub const ATTR_CMN_DATA_PROTECT_FLAGS: u32 = 0x4000_0000;

pub const ATTR_VOL_NAME: u32 = 0x0000_2000;
pub const ATTR_VOL_INFO: u32 = 0x8000_0000;

pub const ATTR_FILE_DEVTYPE: u32 = 0x0000_0020;

// Settable masks (`sys/attr.h`).
const ATTR_CMN_SETMASK: u32 = 0x51C7_FF00;
const ATTR_CMN_VOLSETMASK: u32 = 0x0000_6700;
const ATTR_VOL_SETMASK: u32 = 0x8000_2000;
const ATTR_DIR_SETMASK: u32 = 0x0000_0000;
const ATTR_FILE_SETMASK: u32 = 0x0000_0020;
const ATTR_FORK_SETMASK: u32 = 0x0000_0000;

const ATTR_BIT_MAP_COUNT: u16 = 5;
const ATTR_MAX_BUFFER: usize = 8192;
const MAXPATHLEN: usize = 1024;

// Options (`sys/attr.h`, `sys/fcntl.h`).
pub const FSOPT_NOFOLLOW: u32 = 0x0000_0001;
pub const FSOPT_UTIMES_NULL: u32 = 0x0000_0400;
pub const FSOPT_NOFOLLOW_ANY: u32 = 0x0000_0800;
pub const FSOPT_RESOLVE_BENEATH: u32 = 0x0000_1000;

// File flags (`sys/stat.h`).
pub const UF_IMMUTABLE: u32 = 0x0000_0002;
pub const UF_APPEND: u32 = 0x0000_0004;
pub const SF_IMMUTABLE: u32 = 0x0002_0000;
pub const SF_APPEND: u32 = 0x0004_0000;
const UF_SETTABLE: u32 = 0x0000_FFFF;
const SF_SETTABLE: u32 = 0x3FFF_0000;
const SF_SYNTHETIC: u32 = 0xC000_0000;
const IMMUTABLE_APPEND: u32 = UF_IMMUTABLE | UF_APPEND | SF_IMMUTABLE | SF_APPEND;

// Mode bits.
const S_ISUID: u32 = 0o4000;
const S_ISGID: u32 = 0o2000;
const MODE_MASK: u32 = 0o7777;

// ACL (`sys/kauth.h`): a kauth_filesec is a 40-byte
// header (magic, owner GUID, group GUID, entry count)
// plus 24-byte entries.
const KAUTH_FILESEC_MAGIC: u32 = 0x012C_C16D;
const KAUTH_FILESEC_NOACL: i32 = -1;
const KAUTH_ACL_MAX_ENTRIES: i32 = 128;
const FILESEC_HEADER: usize = 40;
const FILESEC_ENTRY: usize = 24;

/// The caller's credentials for authorization. The guest
/// runs as `mobile` (uid 501, gid 20), matching the
/// libSystem bridge's password and group entries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuestCred {
    pub uid: u32,
    pub gid: u32,
    pub groups: Vec<u32>,
}

impl GuestCred {
    /// The guest user.
    pub fn mobile() -> Self {
        Self {
            uid: 501,
            gid: 20,
            groups: vec![20],
        }
    }

    /// The superuser.
    pub fn superuser() -> Self {
        Self {
            uid: 0,
            gid: 0,
            groups: vec![0],
        }
    }

    pub fn is_superuser(&self) -> bool {
        self.uid == 0
    }

    /// Group membership: the effective gid plus the
    /// supplementary groups.
    pub fn is_member(&self, gid: u32) -> bool {
        self.gid == gid || self.groups.contains(&gid)
    }
}

impl Default for GuestCred {
    fn default() -> Self {
        Self::mobile()
    }
}

/// One unpacked setattrlist request. Times are carried
/// (nanoseconds normalized) at unpack.
#[derive(Debug, Default)]
struct Request {
    encoding: Option<u32>,
    crtime: Option<(i64, i64)>,
    modtime: Option<(i64, i64)>,
    acctime: Option<(i64, i64)>,
    bkuptime: Option<(i64, i64)>,
    addedtime: Option<(i64, i64)>,
    finder_info: bool,
    uid: Option<u32>,
    gid: Option<u32>,
    mode: Option<u32>,
    flags: Option<u32>,
    /// ACL present with entries (false when absent or a
    /// NOACL delete).
    acl_entries: bool,
    acl_present: bool,
    owner_uuid: Option<[u8; 16]>,
    group_uuid: Option<[u8; 16]>,
    dataprotect: Option<u32>,
    vol_name: bool,
}

impl Request {
    fn any_time(&self) -> bool {
        self.crtime.is_some()
            || self.modtime.is_some()
            || self.acctime.is_some()
            || self.bkuptime.is_some()
            || self.addedtime.is_some()
    }
}

/// Carry out-of-range nanoseconds into the seconds, as
/// XNU does; a guest value never collides with the
/// `UTIME_NOW`/`UTIME_OMIT` sentinels because those are
/// only meaningful to utimensat, not to this buffer.
fn carry_time(sec: i64, nsec: i64) -> (i64, i64) {
    let carry = nsec.div_euclid(1_000_000_000);
    (sec.saturating_add(carry), nsec.rem_euclid(1_000_000_000))
}

struct Unpacker<'a> {
    buf: &'a [u8],
    cursor: usize,
}

impl<'a> Unpacker<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], DarwinError> {
        if self.cursor + n > self.buf.len() {
            return Err(errno("setattrlist", EINVAL));
        }
        let out = &self.buf[self.cursor..self.cursor + n];
        self.cursor += n;
        Ok(out)
    }

    fn u32(&mut self) -> Result<u32, DarwinError> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes(b.try_into().unwrap()))
    }

    fn time(&mut self) -> Result<(i64, i64), DarwinError> {
        let b = self.take(16)?;
        let sec = i64::from_le_bytes(b[0..8].try_into().unwrap());
        let nsec = i64::from_le_bytes(b[8..16].try_into().unwrap());
        Ok(carry_time(sec, nsec))
    }

    fn uuid(&mut self) -> Result<[u8; 16], DarwinError> {
        let b = self.take(16)?;
        Ok(b.try_into().unwrap())
    }

    /// An attrreference: data offset (relative to the
    /// reference itself) and length.
    fn attrref(&mut self) -> Result<(usize, i32, u32), DarwinError> {
        let at = self.cursor;
        let b = self.take(8)?;
        let offset = i32::from_le_bytes(b[0..4].try_into().unwrap());
        let length = u32::from_le_bytes(b[4..8].try_into().unwrap());
        Ok((at, offset, length))
    }
}

/// Validate the list and unpack the buffer, in XNU's
/// order. Returns the request, or None for an empty
/// request (no bits, or volume info only), which
/// succeeds without a buffer.
fn validate_and_unpack(
    al: &AttrList,
    buf: &[u8],
    buf_size: usize,
) -> Result<Option<Request>, DarwinError> {
    if al.bitmapcount != ATTR_BIT_MAP_COUNT {
        return Err(errno("setattrlist", EINVAL));
    }
    if al.volattr != 0 {
        if al.volattr & !ATTR_VOL_SETMASK != 0
            || al.commonattr & !ATTR_CMN_VOLSETMASK != 0
            || al.fileattr != 0
            || al.forkattr != 0
        {
            return Err(errno("setattrlist", EINVAL));
        }
    } else if al.commonattr & !ATTR_CMN_SETMASK != 0
        || al.fileattr & !ATTR_FILE_SETMASK != 0
        || al.dirattr & !ATTR_DIR_SETMASK != 0
        || al.forkattr & !ATTR_FORK_SETMASK != 0
    {
        return Err(errno("setattrlist", EINVAL));
    }
    if al.commonattr == 0
        && al.volattr & !ATTR_VOL_INFO == 0
        && al.dirattr == 0
        && al.fileattr == 0
        && al.forkattr == 0
    {
        return Ok(None);
    }
    if buf_size > ATTR_MAX_BUFFER {
        return Err(errno("setattrlist", ENOMEM));
    }

    let mut req = Request::default();
    let mut up = Unpacker { buf, cursor: 0 };
    let cmn = al.commonattr;
    if cmn & ATTR_CMN_SCRIPT != 0 {
        req.encoding = Some(up.u32()?);
    }
    if cmn & ATTR_CMN_CRTIME != 0 {
        req.crtime = Some(up.time()?);
    }
    if cmn & ATTR_CMN_MODTIME != 0 {
        req.modtime = Some(up.time()?);
    }
    if cmn & ATTR_CMN_CHGTIME != 0 {
        // Unpacked, then quietly ignored, as XNU does:
        // change time is advisory and never authorized.
        up.time()?;
    }
    if cmn & ATTR_CMN_ACCTIME != 0 {
        req.acctime = Some(up.time()?);
    }
    if cmn & ATTR_CMN_BKUPTIME != 0 {
        req.bkuptime = Some(up.time()?);
    }
    if cmn & ATTR_CMN_FNDRINFO != 0 {
        up.take(32)?;
        req.finder_info = true;
    }
    if cmn & ATTR_CMN_OWNERID != 0 {
        req.uid = Some(up.u32()?);
    }
    if cmn & ATTR_CMN_GRPID != 0 {
        req.gid = Some(up.u32()?);
    }
    if cmn & ATTR_CMN_ACCESSMASK != 0 {
        req.mode = Some(up.u32()? & MODE_MASK);
    }
    if cmn & ATTR_CMN_FLAGS != 0 {
        req.flags = Some(up.u32()?);
    }
    if cmn & ATTR_CMN_EXTENDED_SECURITY != 0 {
        let (at, offset, length) = up.attrref()?;
        if offset < 0 {
            return Err(errno("setattrlist", EINVAL));
        }
        let data = at + offset as usize;
        if data + FILESEC_HEADER > buf.len() {
            return Err(errno("setattrlist", EINVAL));
        }
        let magic = u32::from_le_bytes(buf[data..data + 4].try_into().unwrap());
        if magic != KAUTH_FILESEC_MAGIC {
            return Err(errno("setattrlist", EINVAL));
        }
        let count = i32::from_le_bytes(buf[data + 36..data + 40].try_into().unwrap());
        let whole = if count == KAUTH_FILESEC_NOACL {
            FILESEC_HEADER
        } else if (0..=KAUTH_ACL_MAX_ENTRIES).contains(&count) {
            FILESEC_HEADER + count as usize * FILESEC_ENTRY
        } else {
            return Err(errno("setattrlist", EINVAL));
        };
        if length as usize != whole || data + whole > buf.len() {
            return Err(errno("setattrlist", EINVAL));
        }
        req.acl_present = true;
        req.acl_entries = count != KAUTH_FILESEC_NOACL;
    }
    if cmn & ATTR_CMN_UUID != 0 {
        req.owner_uuid = Some(up.uuid()?);
    }
    if cmn & ATTR_CMN_GRPUUID != 0 {
        req.group_uuid = Some(up.uuid()?);
    }
    if cmn & ATTR_CMN_ADDEDTIME != 0 {
        req.addedtime = Some(up.time()?);
    }
    if cmn & ATTR_CMN_DATA_PROTECT_FLAGS != 0 {
        req.dataprotect = Some(up.u32()?);
    }

    if al.volattr & ATTR_VOL_INFO != 0 && al.volattr & ATTR_VOL_NAME != 0 {
        let (at, offset, length) = up.attrref()?;
        if offset < 0
            || length == 0
            || (length as usize) > buf_size
            || buf_size - (length as usize) < (offset as usize)
        {
            return Err(errno("setattrlist", EINVAL));
        }
        if at + offset as usize + length as usize >= buf_size {
            return Err(errno("setattrlist", EINVAL));
        }
        req.vol_name = true;
    }

    if al.fileattr & ATTR_FILE_DEVTYPE != 0 {
        return Err(errno("setattrlist", EINVAL));
    }
    Ok(Some(req))
}

/// Authorize the whole request against the current
/// attributes and compute the new attributes. Nothing
/// is applied here; the caller writes the result back
/// in one step.
fn authorize(
    current: &FileAttrs,
    req: &Request,
    al: &AttrList,
    options: u32,
    cred: &GuestCred,
    now: (i64, i64),
) -> Result<FileAttrs, DarwinError> {
    let suser = cred.is_superuser();
    let is_owner = cred.uid == current.uid;
    let writable = suser
        || if is_owner {
            current.mode & 0o200 != 0
        } else if cred.is_member(current.gid) {
            current.mode & 0o020 != 0
        } else {
            current.mode & 0o002 != 0
        };
    // KAUTH_VNODE_WRITE_ATTRIBUTES: ownership, or write
    // access to the file (the utimes(NULL) rule).
    let write_attributes_ok = suser || is_owner || writable;
    // KAUTH_VNODE_WRITE_SECURITY: ownership.
    let write_security_ok = suser || is_owner;

    let mut need_write_security = false;
    let mut need_write_attributes = false;
    let mut need_take_ownership = false;
    let mut need_write_extattributes = false;

    // Times: owner and superuser set any time; others
    // only the current time (FSOPT_UTIMES_NULL) on a
    // file they may write.
    if req.any_time() {
        if suser || is_owner {
            need_write_attributes = true;
        } else if options & FSOPT_UTIMES_NULL != 0 {
            need_write_attributes = true;
        } else {
            return Err(errno("setattrlist", EACCES));
        }
    }

    // Mode: an unchanged mode needs no rights.
    let mode_changed = req.mode.is_some_and(|m| m != current.mode);
    if mode_changed {
        let mode = req.mode.unwrap();
        if !suser {
            need_write_security = true;
            if mode & S_ISGID != 0 {
                let group = req.gid.unwrap_or(current.gid);
                if !cred.is_member(group) {
                    return Err(errno("setattrlist", EPERM));
                }
            }
            if mode & S_ISUID != 0 {
                let owner = req.uid.unwrap_or(current.uid);
                if owner != cred.uid {
                    return Err(errno("setattrlist", EPERM));
                }
            }
        }
    }

    // Flags: only settable bits may change; the SF_*
    // half is superuser-only.
    let mut flags_changed = false;
    let mut fdelta = 0u32;
    if let Some(flags) = req.flags {
        let new_flags = flags & !SF_SYNTHETIC;
        let old_flags = current.flags & !SF_SYNTHETIC;
        fdelta = new_flags ^ old_flags;
        if fdelta != 0 {
            flags_changed = true;
            need_write_security = true;
            let legal = if suser {
                UF_SETTABLE | SF_SETTABLE
            } else {
                UF_SETTABLE
            };
            if fdelta & !legal != 0 {
                return Err(errno("setattrlist", EPERM));
            }
        }
    }

    // Owner: superuser-only in effect. A change to a
    // third party is EPERM; taking ownership needs
    // KAUTH_VNODE_TAKE_OWNERSHIP, which only the current
    // owner or superuser holds here.
    let mut chowner = false;
    let mut chgroup = false;
    let mut clear_suid = false;
    let mut clear_sgid = false;
    if let Some(uid) = req.uid {
        if uid != current.uid {
            if !suser && uid != cred.uid {
                return Err(errno("setattrlist", EPERM));
            }
            chowner = true;
        }
        clear_suid = true;
    }
    // Group: owner-to-own-group. Membership in the
    // target group is EPERM, ownership EACCES.
    if let Some(gid) = req.gid {
        if gid != current.gid {
            if !suser && !cred.is_member(gid) {
                return Err(errno("setattrlist", EPERM));
            }
            chgroup = true;
        }
        clear_sgid = true;
    }
    // Owner/group UUIDs: no GUID directory exists here,
    // so a non-null UUID is never the caller's own; the
    // null UUID unsets. Stored UUIDs are always null.
    if let Some(uuid) = req.owner_uuid {
        if uuid != [0u8; 16] {
            if !suser {
                return Err(errno("setattrlist", EPERM));
            }
            chowner = true;
            clear_suid = true;
        }
    }
    if let Some(uuid) = req.group_uuid {
        if uuid != [0u8; 16] {
            if !suser {
                return Err(errno("setattrlist", EPERM));
            }
            chgroup = true;
        }
    }
    if chowner || chgroup || clear_suid || clear_sgid {
        if !suser {
            if chowner {
                need_take_ownership = true;
            }
            if chgroup && !chowner {
                need_write_security = true;
            }
        }
    }

    // ACL: adding entries needs WRITE_SECURITY; deleting
    // an ACL this runtime never stored needs nothing.
    if req.acl_present && req.acl_entries {
        need_write_security = true;
    }
    // Script encoding: WRITE_ATTRIBUTES.
    if req.encoding.is_some() {
        need_write_attributes = true;
    }
    // Finder info: WRITE_EXTATTRIBUTES (volume Finder
    // info is refused below, before this matters).
    if req.finder_info && al.volattr & ATTR_VOL_INFO == 0 {
        need_write_extattributes = true;
    }

    // The new mode: the requested mode, or the current
    // mode with set-id bits stripped when an owner or
    // group is in the request without a mode.
    let mut new_mode = req.mode.unwrap_or(current.mode);
    let mut strip_applied = false;
    if (chowner || chgroup || clear_suid || clear_sgid)
        && req.mode.is_none()
        && new_mode & (S_ISUID | S_ISGID) != 0
    {
        new_mode &= !(S_ISUID | S_ISGID);
        strip_applied = true;
    }

    // Immutable/append-only: blocks every other change
    // unless this call changes one of those flags.
    if current.flags & IMMUTABLE_APPEND != 0 {
        let exempt = flags_changed && fdelta & IMMUTABLE_APPEND != 0;
        let effective_change = req.any_time()
            || mode_changed
            || strip_applied
            || flags_changed
            || chowner
            || chgroup
            || (req.acl_present && req.acl_entries)
            || req.encoding.is_some()
            || req.dataprotect.is_some()
            || req.finder_info;
        if effective_change && !exempt {
            return Err(errno("setattrlist", EPERM));
        }
    }

    if need_write_security && !write_security_ok {
        return Err(errno("setattrlist", EACCES));
    }
    if need_take_ownership && !write_security_ok {
        return Err(errno("setattrlist", EACCES));
    }
    if need_write_attributes && !write_attributes_ok {
        return Err(errno("setattrlist", EACCES));
    }
    if need_write_extattributes && !write_attributes_ok {
        return Err(errno("setattrlist", EACCES));
    }

    // Volume Finder info is HFS boot data; there is no
    // HFS here.
    if req.finder_info && al.volattr & ATTR_VOL_INFO != 0 {
        return Err(errno("setattrlist", EINVAL));
    }
    // Volume rename has no home here. Checked before
    // anything is applied, so a failure changes nothing.
    if req.vol_name {
        return Err(errno("setattrlist", ENOTSUP));
    }

    let mut new = *current;
    if let Some(uid) = req.uid {
        new.uid = uid;
    }
    if let Some(gid) = req.gid {
        new.gid = gid;
    }
    new.mode = new_mode;
    if let Some(flags) = req.flags {
        new.flags = (flags & !SF_SYNTHETIC) | (current.flags & SF_SYNTHETIC);
    }
    if let Some(t) = req.acctime {
        new.atime = if options & FSOPT_UTIMES_NULL != 0 {
            now
        } else {
            t
        };
    }
    if let Some(t) = req.modtime {
        new.mtime = if options & FSOPT_UTIMES_NULL != 0 {
            now
        } else {
            t
        };
    }
    if new != *current {
        new.ctime = now;
    }
    Ok(new)
}

/// Validate, unpack, authorize, and compute the new
/// attributes for one request. `buf_size` is the
/// declared buffer size (the ENOMEM check runs against
/// it); `buf` holds the bytes actually read, which the
/// caller guarantees cover `buf_size` whenever
/// `buf_size <= 8192`. An empty request returns the
/// current attributes unchanged.
pub fn plan_setattr(
    current: &FileAttrs,
    al: &AttrList,
    buf: &[u8],
    buf_size: usize,
    options: u32,
    cred: &GuestCred,
    now: (i64, i64),
) -> Result<FileAttrs, DarwinError> {
    match validate_and_unpack(al, buf, buf_size)? {
        None => Ok(*current),
        Some(req) => authorize(current, &req, al, options, cred, now),
    }
}

/// Which file a setattrlist call names.
#[derive(Debug, Clone, Copy)]
pub enum SetAttrTarget<'a> {
    Path(&'a str),
    Fd(i32),
    At(i32, &'a str),
}

/// Run one setattrlist-family call against the guest
/// file table: hold the target, plan the change, apply
/// it in one write. `now` is the caller's clock, used
/// for `FSOPT_UTIMES_NULL` and the change time.
pub fn setattrlist(
    table: &mut GuestFdTable,
    target: SetAttrTarget,
    al: &AttrList,
    buf: &[u8],
    buf_size: usize,
    options: u32,
    cred: &GuestCred,
    now: (i64, i64),
) -> Result<(), DarwinError> {
    let held: HeldTarget = match target {
        SetAttrTarget::Fd(fd) => table.hold_fd(fd)?,
        SetAttrTarget::Path(path) => {
            check_path(path, options)?;
            table.hold_path(path)?
        }
        SetAttrTarget::At(dirfd, path) => {
            check_path(path, options)?;
            table.hold_at(dirfd, path)?
        }
    };
    setattrlist_held(table, &held, al, buf, buf_size, options, cred, now)
}

/// Plan and apply one request against an already-held
/// target. The syscall layer holds the target before
/// copying in the attrlist, as XNU does (the lookup
/// errors beat a bad attrlist pointer).
#[allow(clippy::too_many_arguments)]
pub fn setattrlist_held(
    table: &mut GuestFdTable,
    held: &HeldTarget,
    al: &AttrList,
    buf: &[u8],
    buf_size: usize,
    options: u32,
    cred: &GuestCred,
    now: (i64, i64),
) -> Result<(), DarwinError> {
    let current = table.attrs_of(held);
    let new = plan_setattr(&current, al, buf, buf_size, options, cred, now)?;
    if new != current {
        table.apply_attrs(held, new);
    }
    Ok(())
}

/// The restricted-lookup refusal, checked before any
/// lookup: `FSOPT_NOFOLLOW_ANY` and
/// `FSOPT_RESOLVE_BENEATH` are `ENOTSUP`.
pub fn check_lookup_options(options: u32) -> Result<(), DarwinError> {
    if options & (FSOPT_NOFOLLOW_ANY | FSOPT_RESOLVE_BENEATH) != 0 {
        return Err(errno("setattrlist", ENOTSUP));
    }
    Ok(())
}

/// Pre-lookup path checks: the copy-in length limit,
/// then the restricted-lookup refusal.
fn check_path(path: &str, options: u32) -> Result<(), DarwinError> {
    if path.len() >= MAXPATHLEN {
        return Err(errno("setattrlist", ENAMETOOLONG));
    }
    check_lookup_options(options)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn al(commonattr: u32) -> AttrList {
        AttrList {
            bitmapcount: 5,
            commonattr,
            ..Default::default()
        }
    }

    fn plan(current: &FileAttrs, list: &AttrList, buf: &[u8]) -> Result<FileAttrs, DarwinError> {
        plan_setattr(
            current,
            list,
            buf,
            buf.len(),
            0,
            &GuestCred::mobile(),
            (1_700_000_000, 0),
        )
    }

    fn errno_of(r: &Result<FileAttrs, DarwinError>) -> i32 {
        match r {
            Ok(_) => 0,
            Err(DarwinError::SystemCall { errno, .. }) => *errno,
            Err(e) => panic!("unexpected error {e}"),
        }
    }

    #[test]
    fn attrlist_guest_bytes_round_trip() {
        let list = AttrList {
            bitmapcount: 5,
            commonattr: 0x1234,
            volattr: 0x8000_2000,
            dirattr: 1,
            fileattr: 2,
            forkattr: 3,
        };
        assert_eq!(
            AttrList::from_guest_bytes(&list.to_guest_bytes()),
            Some(list)
        );
        assert_eq!(AttrList::from_guest_bytes(&[0u8; 10]), None);
    }

    #[test]
    fn carry_time_normalizes_both_directions() {
        assert_eq!(carry_time(10, 1_500_000_000), (11, 500_000_000));
        assert_eq!(carry_time(10, -1), (9, 999_999_999));
        assert_eq!(carry_time(10, 5), (10, 5));
    }

    #[test]
    fn validation_order_bitmapcount_masks_empty_enomem() {
        let cur = FileAttrs::file_default();
        // Bad bitmapcount wins over everything.
        let mut bad = al(0);
        bad.bitmapcount = 4;
        assert_eq!(errno_of(&plan(&cur, &bad, &[])), EINVAL);
        // Out-of-mask common bit.
        assert_eq!(errno_of(&plan(&cur, &al(0x1), &[])), EINVAL);
        // Empty request succeeds with no buffer.
        assert_eq!(plan(&cur, &al(0), &[]).unwrap(), cur);
        // Oversize buffer on a non-empty request.
        let list = al(ATTR_CMN_ACCESSMASK);
        let r = plan_setattr(&cur, &list, &[], 8193, 0, &GuestCred::mobile(), (0, 0));
        assert_eq!(errno_of(&r), ENOMEM);
        // Buffer overrun while unpacking.
        assert_eq!(errno_of(&plan(&cur, &list, &[0u8; 2])), EINVAL);
    }

    #[test]
    fn volume_branch_restricts_common_attrs() {
        let cur = FileAttrs::file_default();
        // MODE is not in ATTR_CMN_VOLSETMASK.
        let list = AttrList {
            bitmapcount: 5,
            commonattr: ATTR_CMN_ACCESSMASK,
            volattr: ATTR_VOL_INFO | ATTR_VOL_NAME,
            ..Default::default()
        };
        assert_eq!(errno_of(&plan(&cur, &list, &[0u8; 64])), EINVAL);
        // Volume info alone is an empty request.
        let info_only = AttrList {
            bitmapcount: 5,
            volattr: ATTR_VOL_INFO,
            ..Default::default()
        };
        assert_eq!(plan(&cur, &info_only, &[]).unwrap(), cur);
    }

    #[test]
    fn acl_validation_is_whole_or_einval() {
        let cur = FileAttrs::file_default();
        let list = al(ATTR_CMN_EXTENDED_SECURITY);
        let build = |count: i32, magic: u32, len_override: Option<u32>| {
            let whole = if count == -1 {
                FILESEC_HEADER
            } else {
                FILESEC_HEADER + count.max(0) as usize * FILESEC_ENTRY
            };
            let mut buf = vec![0u8; 8 + whole + 8];
            // attrref at 0: offset 8, length whole.
            buf[0..4].copy_from_slice(&8i32.to_le_bytes());
            buf[4..8].copy_from_slice(&len_override.unwrap_or(whole as u32).to_le_bytes());
            buf[8..12].copy_from_slice(&magic.to_le_bytes());
            buf[8 + 36..8 + 40].copy_from_slice(&count.to_le_bytes());
            buf
        };
        assert!(plan(&cur, &list, &build(0, KAUTH_FILESEC_MAGIC, None)).is_ok());
        assert!(plan(&cur, &list, &build(-1, KAUTH_FILESEC_MAGIC, None)).is_ok());
        assert_eq!(
            errno_of(&plan(&cur, &list, &build(0, 0xdead, None))),
            EINVAL
        );
        assert_eq!(
            errno_of(&plan(&cur, &list, &build(129, KAUTH_FILESEC_MAGIC, None))),
            EINVAL
        );
        assert_eq!(
            errno_of(&plan(&cur, &list, &build(1, KAUTH_FILESEC_MAGIC, Some(40)))),
            EINVAL
        );
    }
}
