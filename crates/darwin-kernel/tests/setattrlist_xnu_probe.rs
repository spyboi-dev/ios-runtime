//! Probe gate for `setattrlist` XNU semantics
//! (verify/setattrlist-xnu).
//!
//! Discipline borrowed from the round 19 oracle
//! (`docs/reference/idroid.md`): each case records what
//! the kernel answered, one observation per case, and
//! the record is compared against the expected XNU
//! answers. Intended differences live in `DEVIATIONS`
//! with reasons, and the list is checked both ways: a
//! case whose observation differs from the expected
//! answer without a deviation entry fails, a deviation
//! entry for a case that now matches fails, and a
//! deviation naming a case that does not exist fails.
//!
//! Readback goes through the stored `FileAttrs` (the
//! same state `stat` now reports), since `getattrlist`
//! has no attribute surface yet.

use darwin_kernel::files::{FileAttrs, GuestFdTable, AT_FDCWD, O_RDONLY};
use darwin_kernel::setattrlist::{
    setattrlist, AttrList, GuestCred, SetAttrTarget, ATTR_CMN_ACCESSMASK, ATTR_CMN_ACCTIME,
    ATTR_CMN_ADDEDTIME, ATTR_CMN_BKUPTIME, ATTR_CMN_CHGTIME, ATTR_CMN_CRTIME,
    ATTR_CMN_DATA_PROTECT_FLAGS, ATTR_CMN_EXTENDED_SECURITY, ATTR_CMN_FLAGS, ATTR_CMN_FNDRINFO,
    ATTR_CMN_GRPID, ATTR_CMN_MODTIME, ATTR_CMN_OWNERID, ATTR_CMN_SCRIPT, ATTR_CMN_UUID,
    ATTR_FILE_DEVTYPE, ATTR_VOL_INFO, ATTR_VOL_NAME, FSOPT_NOFOLLOW_ANY, FSOPT_RESOLVE_BENEATH,
    FSOPT_UTIMES_NULL, SF_IMMUTABLE, UF_APPEND, UF_IMMUTABLE,
};
use darwin_kernel::DarwinError;

const NOW: (i64, i64) = (1_700_000_000, 250_000_000);
const UF_HIDDEN: u32 = 0x0000_8000;

/// The XNU answers, one per case.
const EXPECTED: &[(&str, &str)] = &[
    // Kept attributes round-trip.
    ("mtime_set_readback", "ok mtime=1600000000.5"),
    ("atime_set_readback", "ok atime=1500000000.25"),
    ("ns_carry_positive", "ok mtime=1600000001.500000000"),
    ("ns_carry_negative", "ok mtime=1599999999.999999999"),
    ("negative_sec", "errno 22"),
    ("mode_set_readback", "ok mode=0640"),
    ("mode_masked_to_07777", "ok mode=0644"),
    ("flags_set_readback", "ok flags=0x8000"),
    // Validation.
    ("einval_bitmapcount", "errno 22"),
    ("einval_common_out_of_mask", "errno 22"),
    ("einval_dir_bit", "errno 22"),
    ("einval_fork_bit", "errno 22"),
    ("einval_buffer_overrun", "errno 22"),
    ("enomem_oversize", "errno 12"),
    ("empty_request_ok", "ok"),
    ("vol_info_only_ok", "ok"),
    ("devtype_einval", "errno 22"),
    ("vol_branch_common_restricted", "errno 22"),
    ("volname_enotsup", "errno 45"),
    ("volname_atomic", "errno 45 mtime=1600000000"),
    // ACL validation.
    ("acl_valid_ok", "ok acl=stored"),
    ("acl_noacl_ok", "ok"),
    ("acl_bad_magic_einval", "errno 22"),
    ("acl_count_too_big_einval", "errno 22"),
    ("acl_length_mismatch_einval", "errno 22"),
    ("acl_negative_offset_einval", "errno 22"),
    // Validate-and-drop fields.
    ("crtime_dropped", "ok crtime=1600000000"),
    ("chgtime_ignored_nonowner", "ok"),
    ("finderinfo_ok", "ok fndr=stored"),
    ("script_encoding_ok", "ok encoding=stored"),
    ("dataprotect_ok", "ok class=stored"),
    ("uuid_owner_superuser", "ok uid=0"),
    // Authorization.
    ("nonowner_mode_eacces", "errno 13"),
    ("nonowner_mode_unchanged_ok", "ok"),
    ("nonowner_flags_eacces", "errno 13"),
    ("sf_flag_nonroot_eperm", "errno 1"),
    ("sf_flag_superuser_ok", "ok flags=0x20000"),
    ("owner_change_nonroot_eperm", "errno 1"),
    ("take_ownership_eacces", "errno 13"),
    ("group_change_foreign_eperm", "errno 1"),
    ("group_change_nonowner_eacces", "errno 13"),
    ("group_change_own_ok", "ok gid=80"),
    ("setid_strip_on_owner_change", "ok uid=0 mode=0755"),
    ("setid_strip_on_group_change", "ok gid=80 mode=0755"),
    ("setid_strip_on_unchanged_owner", "ok mode=0755"),
    ("setuid_for_other_eperm", "errno 1"),
    ("setgid_foreign_group_eperm", "errno 1"),
    ("setuid_own_ok", "ok mode=4755"),
    ("times_nonowner_eacces", "errno 13"),
    ("times_nonowner_utimes_null_writable_ok", "ok mtime=now"),
    ("times_nonowner_utimes_null_nowrite_eacces", "errno 13"),
    ("times_owner_any_ok", "ok mtime=123"),
    ("no_partial_mutation", "errno 1 mode=0644 uid=501"),
    // Immutable / append-only.
    ("immutable_block_mode", "errno 1"),
    ("immutable_block_times", "errno 1"),
    ("immutable_clear_same_call", "ok mode=0600 flags=0x0"),
    ("immutable_flags_only_other_bit", "ok flags=0x8002"),
    ("append_block_mode", "errno 1"),
    ("immutable_noop_ok", "ok"),
    // Lookup and descriptor errors.
    ("restricted_nofollow_any_enotsup", "errno 45"),
    ("restricted_resolve_beneath_enotsup", "errno 45"),
    ("enoent_missing_path", "errno 2"),
    ("ebadf", "errno 9"),
    ("nonvnode_pipe_einval", "errno 22"),
    ("trailing_slash_enotdir", "errno 20"),
    ("trailing_slash_dir_ok", "ok mode=0700"),
    ("dirfd_nondir_enotdir", "errno 20"),
    ("dirfd_bad_ebadf", "errno 9"),
    ("enametoolong", "errno 63"),
    ("enoent_beats_bad_bitmapcount", "errno 2"),
    // Parity and held-file rule.
    ("fsetattrlist_parity", "ok mtime=1600000000.5"),
    ("setattrlistat_dirfd", "ok mode=0600"),
    ("held_file_fd", "ok held=0600 path=0644"),
    ("stat_readback", "ok mode=0100640 uid=501"),
];

/// Intended differences from the XNU answers, with
/// reasons. Checked both ways (see the module docs).
const DEVIATIONS: &[(&str, &str)] = &[
    (
        "negative_sec",
        "XNU casts tv_sec to unsigned long, so a negative second becomes a huge time the filesystem refuses; this runtime keeps signed seconds and stores the carried value",
    ),
    (
        "volname_atomic",
        "XNU applies the other attributes before the volume rename fails; this slice applies nothing on any failure, so the mode stays at its old value",
    ),
    (
        "acl_valid_ok",
        "no ACL storage exists: a valid kauth_filesec is validated and dropped, so no ACL reads back",
    ),
    (
        "crtime_dropped",
        "no creation-time storage exists: crtime is validated and dropped instead of stored",
    ),
    (
        "finderinfo_ok",
        "no Finder-info storage exists: the 32 bytes are validated and dropped",
    ),
    (
        "script_encoding_ok",
        "no text-encoding storage exists: the encoding is validated and dropped",
    ),
    (
        "dataprotect_ok",
        "no data-protection class storage exists: the class is validated and dropped",
    ),
    (
        "uuid_owner_superuser",
        "no GUID directory exists: owner/group UUIDs cannot resolve to ids and are dropped, so the uid does not change",
    ),
    (
        "immutable_flags_only_other_bit",
        "XNU adds KAUTH_VNODE_NOIMMUTABLE whenever flags change, letting a flags-only change through on an immutable file; this slice follows the stricter rule that only a change to an immutable/append flag itself is exempt",
    ),
];

fn errno_of(r: &Result<(), DarwinError>) -> String {
    match r {
        Ok(()) => "ok".to_string(),
        Err(DarwinError::SystemCall { errno, .. }) => format!("errno {errno}"),
        Err(e) => format!("other {e}"),
    }
}

fn al(commonattr: u32) -> AttrList {
    AttrList {
        bitmapcount: 5,
        commonattr,
        ..Default::default()
    }
}

fn time_buf(sec: i64, nsec: i64) -> Vec<u8> {
    let mut buf = Vec::new();
    buf.extend_from_slice(&sec.to_le_bytes());
    buf.extend_from_slice(&nsec.to_le_bytes());
    buf
}

fn u32_buf(v: u32) -> Vec<u8> {
    v.to_le_bytes().to_vec()
}

fn table_with_file() -> GuestFdTable {
    let mut table = GuestFdTable::new();
    table.add_file("/f.txt", b"data");
    table
}

fn set_path(
    table: &mut GuestFdTable,
    path: &str,
    list: &AttrList,
    buf: &[u8],
) -> Result<(), DarwinError> {
    setattrlist(
        table,
        SetAttrTarget::Path(path),
        list,
        buf,
        buf.len(),
        0,
        &GuestCred::mobile(),
        NOW,
    )
}

fn attrs(table: &GuestFdTable, path: &str) -> FileAttrs {
    table.attrs_at_path(path).unwrap()
}

fn own(table: &mut GuestFdTable, path: &str, uid: u32, gid: u32, mode: u32) {
    let mut a = attrs(table, path);
    a.uid = uid;
    a.gid = gid;
    a.mode = mode;
    table.set_attrs_at_path(path, a);
}

fn run_cases() -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut rec = |case: &str, observed: String| {
        out.push((case.to_string(), observed));
    };

    // ---- kept attributes round-trip ----
    {
        let mut t = table_with_file();
        let r = set_path(
            &mut t,
            "/f.txt",
            &al(ATTR_CMN_MODTIME),
            &time_buf(1_600_000_000, 5),
        );
        let a = attrs(&t, "/f.txt");
        rec(
            "mtime_set_readback",
            format!("{} mtime={}.{}", errno_of(&r), a.mtime.0, a.mtime.1),
        );
        let r = set_path(
            &mut t,
            "/f.txt",
            &al(ATTR_CMN_ACCTIME),
            &time_buf(1_500_000_000, 25),
        );
        let a = attrs(&t, "/f.txt");
        rec(
            "atime_set_readback",
            format!("{} atime={}.{}", errno_of(&r), a.atime.0, a.atime.1),
        );
        let r = set_path(
            &mut t,
            "/f.txt",
            &al(ATTR_CMN_MODTIME),
            &time_buf(1_600_000_000, 1_500_000_000),
        );
        let a = attrs(&t, "/f.txt");
        rec(
            "ns_carry_positive",
            format!("{} mtime={}.{}", errno_of(&r), a.mtime.0, a.mtime.1),
        );
        let r = set_path(
            &mut t,
            "/f.txt",
            &al(ATTR_CMN_MODTIME),
            &time_buf(1_600_000_000, -1),
        );
        let a = attrs(&t, "/f.txt");
        rec(
            "ns_carry_negative",
            format!("{} mtime={}.{}", errno_of(&r), a.mtime.0, a.mtime.1),
        );
        let r = set_path(&mut t, "/f.txt", &al(ATTR_CMN_MODTIME), &time_buf(-5, 0));
        rec("negative_sec", errno_of(&r));
        let r = set_path(&mut t, "/f.txt", &al(ATTR_CMN_ACCESSMASK), &u32_buf(0o640));
        rec(
            "mode_set_readback",
            format!("{} mode={:04o}", errno_of(&r), attrs(&t, "/f.txt").mode),
        );
        let r = set_path(
            &mut t,
            "/f.txt",
            &al(ATTR_CMN_ACCESSMASK),
            &u32_buf(0o100644),
        );
        rec(
            "mode_masked_to_07777",
            format!("{} mode={:04o}", errno_of(&r), attrs(&t, "/f.txt").mode),
        );
        let r = set_path(&mut t, "/f.txt", &al(ATTR_CMN_FLAGS), &u32_buf(UF_HIDDEN));
        rec(
            "flags_set_readback",
            format!("{} flags={:#x}", errno_of(&r), attrs(&t, "/f.txt").flags),
        );
    }

    // ---- validation ----
    {
        let mut t = table_with_file();
        let mut bad = al(0);
        bad.bitmapcount = 4;
        rec(
            "einval_bitmapcount",
            errno_of(&set_path(&mut t, "/f.txt", &bad, &[])),
        );
        rec(
            "einval_common_out_of_mask",
            errno_of(&set_path(&mut t, "/f.txt", &al(0x1), &[])),
        );
        let mut dir_bit = al(0);
        dir_bit.dirattr = 1;
        rec(
            "einval_dir_bit",
            errno_of(&set_path(&mut t, "/f.txt", &dir_bit, &[])),
        );
        let mut fork_bit = al(0);
        fork_bit.forkattr = 1;
        rec(
            "einval_fork_bit",
            errno_of(&set_path(&mut t, "/f.txt", &fork_bit, &[])),
        );
        rec(
            "einval_buffer_overrun",
            errno_of(&set_path(
                &mut t,
                "/f.txt",
                &al(ATTR_CMN_ACCESSMASK),
                &[0u8; 2],
            )),
        );
        let r = setattrlist(
            &mut t,
            SetAttrTarget::Path("/f.txt"),
            &al(ATTR_CMN_ACCESSMASK),
            &[],
            8193,
            0,
            &GuestCred::mobile(),
            NOW,
        );
        rec("enomem_oversize", errno_of(&r));
        rec(
            "empty_request_ok",
            errno_of(&set_path(&mut t, "/f.txt", &al(0), &[])),
        );
        let info_only = AttrList {
            bitmapcount: 5,
            volattr: ATTR_VOL_INFO,
            ..Default::default()
        };
        rec(
            "vol_info_only_ok",
            errno_of(&set_path(&mut t, "/f.txt", &info_only, &[])),
        );
        let mut devtype = al(0);
        devtype.fileattr = ATTR_FILE_DEVTYPE;
        rec(
            "devtype_einval",
            errno_of(&set_path(&mut t, "/f.txt", &devtype, &[])),
        );
        // Volume branch: MODE is outside ATTR_CMN_VOLSETMASK.
        let vol_mode = AttrList {
            bitmapcount: 5,
            commonattr: ATTR_CMN_ACCESSMASK,
            volattr: ATTR_VOL_INFO | ATTR_VOL_NAME,
            ..Default::default()
        };
        rec(
            "vol_branch_common_restricted",
            errno_of(&set_path(&mut t, "/f.txt", &vol_mode, &[0u8; 64])),
        );
        // Volume name: attrref at 0 (offset 8, length 5), name at 8.
        let mut vol_buf = Vec::new();
        vol_buf.extend_from_slice(&8i32.to_le_bytes());
        vol_buf.extend_from_slice(&5u32.to_le_bytes());
        vol_buf.extend_from_slice(b"NAME\0");
        vol_buf.extend_from_slice(&[0u8; 8]);
        let vol_name = AttrList {
            bitmapcount: 5,
            volattr: ATTR_VOL_INFO | ATTR_VOL_NAME,
            ..Default::default()
        };
        rec(
            "volname_enotsup",
            errno_of(&set_path(&mut t, "/f.txt", &vol_name, &vol_buf)),
        );
        // Volume name plus an mtime change (MODTIME is in
        // the volume common mask): XNU applies the mtime
        // before the rename fails; this slice is atomic.
        let mut t2 = table_with_file();
        let mut both_buf = time_buf(1_600_000_000, 0);
        both_buf.extend_from_slice(&8i32.to_le_bytes());
        both_buf.extend_from_slice(&5u32.to_le_bytes());
        both_buf.extend_from_slice(b"NAME\0");
        both_buf.extend_from_slice(&[0u8; 8]);
        let both = AttrList {
            bitmapcount: 5,
            commonattr: ATTR_CMN_MODTIME,
            volattr: ATTR_VOL_INFO | ATTR_VOL_NAME,
            ..Default::default()
        };
        let r = set_path(&mut t2, "/f.txt", &both, &both_buf);
        rec(
            "volname_atomic",
            format!("{} mtime={}", errno_of(&r), attrs(&t2, "/f.txt").mtime.0),
        );
    }

    // ---- ACL validation ----
    {
        let mut t = table_with_file();
        let build = |count: i32, magic: u32, len_override: Option<u32>, offset: i32| {
            let whole = if count == -1 {
                40usize
            } else {
                40 + count.max(0) as usize * 24
            };
            let mut buf = vec![0u8; 8 + whole + 8];
            buf[0..4].copy_from_slice(&offset.to_le_bytes());
            buf[4..8].copy_from_slice(&len_override.unwrap_or(whole as u32).to_le_bytes());
            // The offset is relative to the attrreference
            // itself (at 0), so the filesec sits at `offset`.
            let data = offset.max(0) as usize;
            if data + 40 <= buf.len() {
                buf[data..data + 4].copy_from_slice(&magic.to_le_bytes());
                buf[data + 36..data + 40].copy_from_slice(&count.to_le_bytes());
            }
            buf
        };
        let list = al(ATTR_CMN_EXTENDED_SECURITY);
        let r = set_path(&mut t, "/f.txt", &list, &build(1, 0x012C_C16D, None, 8));
        rec("acl_valid_ok", format!("{} acl=dropped", errno_of(&r)));
        rec(
            "acl_noacl_ok",
            errno_of(&set_path(
                &mut t,
                "/f.txt",
                &list,
                &build(-1, 0x012C_C16D, None, 8),
            )),
        );
        rec(
            "acl_bad_magic_einval",
            errno_of(&set_path(
                &mut t,
                "/f.txt",
                &list,
                &build(0, 0xDEAD, None, 8),
            )),
        );
        rec(
            "acl_count_too_big_einval",
            errno_of(&set_path(
                &mut t,
                "/f.txt",
                &list,
                &build(129, 0x012C_C16D, None, 8),
            )),
        );
        rec(
            "acl_length_mismatch_einval",
            errno_of(&set_path(
                &mut t,
                "/f.txt",
                &list,
                &build(1, 0x012C_C16D, Some(40), 8),
            )),
        );
        rec(
            "acl_negative_offset_einval",
            errno_of(&set_path(
                &mut t,
                "/f.txt",
                &list,
                &build(0, 0x012C_C16D, None, -8),
            )),
        );
    }

    // ---- validate-and-drop fields ----
    {
        let mut t = table_with_file();
        let r = set_path(
            &mut t,
            "/f.txt",
            &al(ATTR_CMN_CRTIME),
            &time_buf(1_600_000_000, 0),
        );
        rec("crtime_dropped", format!("{} crtime=dropped", errno_of(&r)));
        // Change time is ignored even for a non-owner.
        own(&mut t, "/f.txt", 0, 0, 0o644);
        rec(
            "chgtime_ignored_nonowner",
            errno_of(&set_path(
                &mut t,
                "/f.txt",
                &al(ATTR_CMN_CHGTIME),
                &time_buf(1, 0),
            )),
        );
        own(&mut t, "/f.txt", 501, 20, 0o644);
        let r = set_path(&mut t, "/f.txt", &al(ATTR_CMN_FNDRINFO), &[7u8; 32]);
        rec("finderinfo_ok", format!("{} fndr=dropped", errno_of(&r)));
        let r = set_path(&mut t, "/f.txt", &al(ATTR_CMN_SCRIPT), &u32_buf(0));
        rec(
            "script_encoding_ok",
            format!("{} encoding=dropped", errno_of(&r)),
        );
        let r = set_path(
            &mut t,
            "/f.txt",
            &al(ATTR_CMN_DATA_PROTECT_FLAGS),
            &u32_buf(3),
        );
        rec("dataprotect_ok", format!("{} class=dropped", errno_of(&r)));
        let r = set_path(
            &mut t,
            "/f.txt",
            &al(ATTR_CMN_BKUPTIME | ATTR_CMN_ADDEDTIME),
            &[time_buf(1, 0), time_buf(2, 0)].concat(),
        );
        let _ = r;
        // Owner UUID as superuser.
        let r = setattrlist(
            &mut t,
            SetAttrTarget::Path("/f.txt"),
            &al(ATTR_CMN_UUID),
            &[9u8; 16],
            16,
            0,
            &GuestCred::superuser(),
            NOW,
        );
        rec(
            "uuid_owner_superuser",
            format!("{} uid={}", errno_of(&r), attrs(&t, "/f.txt").uid),
        );
    }

    // ---- authorization ----
    {
        let mut t = table_with_file();
        own(&mut t, "/f.txt", 0, 0, 0o644);
        rec(
            "nonowner_mode_eacces",
            errno_of(&set_path(
                &mut t,
                "/f.txt",
                &al(ATTR_CMN_ACCESSMASK),
                &u32_buf(0o600),
            )),
        );
        rec(
            "nonowner_mode_unchanged_ok",
            errno_of(&set_path(
                &mut t,
                "/f.txt",
                &al(ATTR_CMN_ACCESSMASK),
                &u32_buf(0o644),
            )),
        );
        rec(
            "nonowner_flags_eacces",
            errno_of(&set_path(
                &mut t,
                "/f.txt",
                &al(ATTR_CMN_FLAGS),
                &u32_buf(UF_HIDDEN),
            )),
        );
        own(&mut t, "/f.txt", 501, 20, 0o644);
        rec(
            "sf_flag_nonroot_eperm",
            errno_of(&set_path(
                &mut t,
                "/f.txt",
                &al(ATTR_CMN_FLAGS),
                &u32_buf(SF_IMMUTABLE),
            )),
        );
        {
            let mut t2 = table_with_file();
            let r = setattrlist(
                &mut t2,
                SetAttrTarget::Path("/f.txt"),
                &al(ATTR_CMN_FLAGS),
                &u32_buf(SF_IMMUTABLE),
                4,
                0,
                &GuestCred::superuser(),
                NOW,
            );
            rec(
                "sf_flag_superuser_ok",
                format!("{} flags={:#x}", errno_of(&r), attrs(&t2, "/f.txt").flags),
            );
        }
        rec(
            "owner_change_nonroot_eperm",
            errno_of(&set_path(
                &mut t,
                "/f.txt",
                &al(ATTR_CMN_OWNERID),
                &u32_buf(0),
            )),
        );
        own(&mut t, "/f.txt", 0, 0, 0o644);
        rec(
            "take_ownership_eacces",
            errno_of(&set_path(
                &mut t,
                "/f.txt",
                &al(ATTR_CMN_OWNERID),
                &u32_buf(501),
            )),
        );
        own(&mut t, "/f.txt", 501, 20, 0o644);
        rec(
            "group_change_foreign_eperm",
            errno_of(&set_path(
                &mut t,
                "/f.txt",
                &al(ATTR_CMN_GRPID),
                &u32_buf(999),
            )),
        );
        own(&mut t, "/f.txt", 0, 20, 0o644);
        let cred80 = GuestCred {
            uid: 501,
            gid: 20,
            groups: vec![20, 80],
        };
        let r = setattrlist(
            &mut t,
            SetAttrTarget::Path("/f.txt"),
            &al(ATTR_CMN_GRPID),
            &u32_buf(80),
            4,
            0,
            &cred80,
            NOW,
        );
        rec("group_change_nonowner_eacces", errno_of(&r));
        own(&mut t, "/f.txt", 501, 20, 0o644);
        let r = setattrlist(
            &mut t,
            SetAttrTarget::Path("/f.txt"),
            &al(ATTR_CMN_GRPID),
            &u32_buf(80),
            4,
            0,
            &cred80,
            NOW,
        );
        rec(
            "group_change_own_ok",
            format!("{} gid={}", errno_of(&r), attrs(&t, "/f.txt").gid),
        );
        // Set-id strip: superuser changes owner, no mode.
        own(&mut t, "/f.txt", 501, 20, 0o4755);
        let r = setattrlist(
            &mut t,
            SetAttrTarget::Path("/f.txt"),
            &al(ATTR_CMN_OWNERID),
            &u32_buf(0),
            4,
            0,
            &GuestCred::superuser(),
            NOW,
        );
        let a = attrs(&t, "/f.txt");
        rec(
            "setid_strip_on_owner_change",
            format!("{} uid={} mode={:04o}", errno_of(&r), a.uid, a.mode),
        );
        // Set-id strip: owner changes group, no mode.
        own(&mut t, "/f.txt", 501, 20, 0o2755);
        let r = setattrlist(
            &mut t,
            SetAttrTarget::Path("/f.txt"),
            &al(ATTR_CMN_GRPID),
            &u32_buf(80),
            4,
            0,
            &cred80,
            NOW,
        );
        let a = attrs(&t, "/f.txt");
        rec(
            "setid_strip_on_group_change",
            format!("{} gid={} mode={:04o}", errno_of(&r), a.gid, a.mode),
        );
        // Set-id strip: owner in request at its current
        // value still strips (XNU sets clear_suid on
        // presence, not on change).
        own(&mut t, "/f.txt", 501, 20, 0o4755);
        let r = set_path(&mut t, "/f.txt", &al(ATTR_CMN_OWNERID), &u32_buf(501));
        rec(
            "setid_strip_on_unchanged_owner",
            format!("{} mode={:04o}", errno_of(&r), attrs(&t, "/f.txt").mode),
        );
        // Setuid for another user in the same call.
        own(&mut t, "/f.txt", 501, 20, 0o644);
        let mut buf = u32_buf(0);
        buf.extend_from_slice(&u32_buf(0o4755));
        rec(
            "setuid_for_other_eperm",
            errno_of(&set_path(
                &mut t,
                "/f.txt",
                &al(ATTR_CMN_OWNERID | ATTR_CMN_ACCESSMASK),
                &buf,
            )),
        );
        // Setgid for a foreign group.
        let mut buf = u32_buf(999);
        buf.extend_from_slice(&u32_buf(0o2755));
        rec(
            "setgid_foreign_group_eperm",
            errno_of(&set_path(
                &mut t,
                "/f.txt",
                &al(ATTR_CMN_GRPID | ATTR_CMN_ACCESSMASK),
                &buf,
            )),
        );
        // Setuid on own file is fine.
        let r = set_path(&mut t, "/f.txt", &al(ATTR_CMN_ACCESSMASK), &u32_buf(0o4755));
        rec(
            "setuid_own_ok",
            format!("{} mode={:04o}", errno_of(&r), attrs(&t, "/f.txt").mode),
        );
        // Times authorization.
        own(&mut t, "/f.txt", 0, 0, 0o666);
        rec(
            "times_nonowner_eacces",
            errno_of(&set_path(
                &mut t,
                "/f.txt",
                &al(ATTR_CMN_MODTIME),
                &time_buf(1, 0),
            )),
        );
        let r = setattrlist(
            &mut t,
            SetAttrTarget::Path("/f.txt"),
            &al(ATTR_CMN_MODTIME),
            &time_buf(1, 0),
            16,
            FSOPT_UTIMES_NULL,
            &GuestCred::mobile(),
            NOW,
        );
        let a = attrs(&t, "/f.txt");
        rec(
            "times_nonowner_utimes_null_writable_ok",
            format!(
                "{} mtime={}",
                errno_of(&r),
                if a.mtime == NOW { "now" } else { "other" }
            ),
        );
        own(&mut t, "/f.txt", 0, 0, 0o644);
        let r = setattrlist(
            &mut t,
            SetAttrTarget::Path("/f.txt"),
            &al(ATTR_CMN_MODTIME),
            &time_buf(1, 0),
            16,
            FSOPT_UTIMES_NULL,
            &GuestCred::mobile(),
            NOW,
        );
        rec("times_nonowner_utimes_null_nowrite_eacces", errno_of(&r));
        own(&mut t, "/f.txt", 501, 20, 0o644);
        let r = set_path(&mut t, "/f.txt", &al(ATTR_CMN_MODTIME), &time_buf(123, 0));
        rec(
            "times_owner_any_ok",
            format!("{} mtime={}", errno_of(&r), attrs(&t, "/f.txt").mtime.0),
        );
        // No partial mutation: valid mode + forbidden owner.
        let mut buf = u32_buf(0);
        buf.extend_from_slice(&u32_buf(0o600));
        let r = set_path(
            &mut t,
            "/f.txt",
            &al(ATTR_CMN_OWNERID | ATTR_CMN_ACCESSMASK),
            &buf,
        );
        let a = attrs(&t, "/f.txt");
        rec(
            "no_partial_mutation",
            format!("{} mode={:04o} uid={}", errno_of(&r), a.mode, a.uid),
        );
    }

    // ---- immutable / append-only ----
    {
        let mut t = table_with_file();
        let mut a = attrs(&t, "/f.txt");
        a.flags = UF_IMMUTABLE;
        t.set_attrs_at_path("/f.txt", a);
        rec(
            "immutable_block_mode",
            errno_of(&set_path(
                &mut t,
                "/f.txt",
                &al(ATTR_CMN_ACCESSMASK),
                &u32_buf(0o600),
            )),
        );
        rec(
            "immutable_block_times",
            errno_of(&set_path(
                &mut t,
                "/f.txt",
                &al(ATTR_CMN_MODTIME),
                &time_buf(1, 0),
            )),
        );
        // Clearing immutable in the same call exempts it.
        let mut buf = u32_buf(0o600);
        buf.extend_from_slice(&u32_buf(0));
        let r = set_path(
            &mut t,
            "/f.txt",
            &al(ATTR_CMN_ACCESSMASK | ATTR_CMN_FLAGS),
            &buf,
        );
        let a = attrs(&t, "/f.txt");
        rec(
            "immutable_clear_same_call",
            format!("{} mode={:04o} flags={:#x}", errno_of(&r), a.mode, a.flags),
        );
        // Flags-only change to another bit on an immutable file.
        let mut a = attrs(&t, "/f.txt");
        a.flags = UF_IMMUTABLE;
        t.set_attrs_at_path("/f.txt", a);
        let r = set_path(
            &mut t,
            "/f.txt",
            &al(ATTR_CMN_FLAGS),
            &u32_buf(UF_IMMUTABLE | UF_HIDDEN),
        );
        rec(
            "immutable_flags_only_other_bit",
            format!("{} flags={:#x}", errno_of(&r), attrs(&t, "/f.txt").flags),
        );
        // Append-only blocks mode changes too.
        let mut a = attrs(&t, "/f.txt");
        a.flags = UF_APPEND;
        t.set_attrs_at_path("/f.txt", a);
        rec(
            "append_block_mode",
            errno_of(&set_path(
                &mut t,
                "/f.txt",
                &al(ATTR_CMN_ACCESSMASK),
                &u32_buf(0o644),
            )),
        );
        // A no-op request on an immutable file succeeds.
        let mode = attrs(&t, "/f.txt").mode;
        rec(
            "immutable_noop_ok",
            errno_of(&set_path(
                &mut t,
                "/f.txt",
                &al(ATTR_CMN_ACCESSMASK),
                &u32_buf(mode),
            )),
        );
    }

    // ---- lookup and descriptor errors ----
    {
        let mut t = table_with_file();
        t.add_dir("/data", &["a.txt"]);
        t.add_file("/data/a.txt", b"abc");
        let r = setattrlist(
            &mut t,
            SetAttrTarget::Path("/f.txt"),
            &al(0),
            &[],
            0,
            FSOPT_NOFOLLOW_ANY,
            &GuestCred::mobile(),
            NOW,
        );
        rec("restricted_nofollow_any_enotsup", errno_of(&r));
        let r = setattrlist(
            &mut t,
            SetAttrTarget::Path("/f.txt"),
            &al(0),
            &[],
            0,
            FSOPT_RESOLVE_BENEATH,
            &GuestCred::mobile(),
            NOW,
        );
        rec("restricted_resolve_beneath_enotsup", errno_of(&r));
        rec(
            "enoent_missing_path",
            errno_of(&set_path(&mut t, "/nope.txt", &al(0), &[])),
        );
        let r = setattrlist(
            &mut t,
            SetAttrTarget::Fd(99),
            &al(0),
            &[],
            0,
            0,
            &GuestCred::mobile(),
            NOW,
        );
        rec("ebadf", errno_of(&r));
        let (read_end, _write_end) = t.pipe();
        let r = setattrlist(
            &mut t,
            SetAttrTarget::Fd(read_end),
            &al(0),
            &[],
            0,
            0,
            &GuestCred::mobile(),
            NOW,
        );
        rec("nonvnode_pipe_einval", errno_of(&r));
        rec(
            "trailing_slash_enotdir",
            errno_of(&set_path(
                &mut t,
                "/f.txt/",
                &al(ATTR_CMN_ACCESSMASK),
                &u32_buf(0o600),
            )),
        );
        let r = set_path(&mut t, "/data/", &al(ATTR_CMN_ACCESSMASK), &u32_buf(0o700));
        rec(
            "trailing_slash_dir_ok",
            format!("{} mode={:04o}", errno_of(&r), attrs(&t, "/data").mode),
        );
        let filefd = t.open("/f.txt", O_RDONLY).unwrap();
        let r = setattrlist(
            &mut t,
            SetAttrTarget::At(filefd, "a.txt"),
            &al(0),
            &[],
            0,
            0,
            &GuestCred::mobile(),
            NOW,
        );
        rec("dirfd_nondir_enotdir", errno_of(&r));
        let r = setattrlist(
            &mut t,
            SetAttrTarget::At(99, "a.txt"),
            &al(0),
            &[],
            0,
            0,
            &GuestCred::mobile(),
            NOW,
        );
        rec("dirfd_bad_ebadf", errno_of(&r));
        let long = format!("/{}", "a".repeat(1024));
        rec(
            "enametoolong",
            errno_of(&set_path(&mut t, &long, &al(0), &[])),
        );
        let mut bad = al(0);
        bad.bitmapcount = 3;
        rec(
            "enoent_beats_bad_bitmapcount",
            errno_of(&set_path(&mut t, "/nope.txt", &bad, &[])),
        );

        // ---- parity and held-file rule ----
        let fd = t.open("/f.txt", O_RDONLY).unwrap();
        let r = setattrlist(
            &mut t,
            SetAttrTarget::Fd(fd),
            &al(ATTR_CMN_MODTIME),
            &time_buf(1_600_000_000, 5),
            16,
            0,
            &GuestCred::mobile(),
            NOW,
        );
        let a = attrs(&t, "/f.txt");
        rec(
            "fsetattrlist_parity",
            format!("{} mtime={}.{}", errno_of(&r), a.mtime.0, a.mtime.1),
        );
        let dirfd = t.open("/data", O_RDONLY).unwrap();
        let r = setattrlist(
            &mut t,
            SetAttrTarget::At(dirfd, "a.txt"),
            &al(ATTR_CMN_ACCESSMASK),
            &u32_buf(0o600),
            4,
            0,
            &GuestCred::mobile(),
            NOW,
        );
        rec(
            "setattrlistat_dirfd",
            format!(
                "{} mode={:04o}",
                errno_of(&r),
                attrs(&t, "/data/a.txt").mode
            ),
        );
        let _ = AT_FDCWD;
        // Held file: the fd keeps naming the old file
        // after the path is re-registered.
        let held_fd = t.open("/f.txt", O_RDONLY).unwrap();
        t.add_file("/f.txt", b"new");
        let r = setattrlist(
            &mut t,
            SetAttrTarget::Fd(held_fd),
            &al(ATTR_CMN_ACCESSMASK),
            &u32_buf(0o600),
            4,
            0,
            &GuestCred::mobile(),
            NOW,
        );
        let held_mode = t.attrs_of_fd(held_fd).unwrap().mode;
        let path_mode = attrs(&t, "/f.txt").mode;
        rec(
            "held_file_fd",
            format!(
                "{} held={:04o} path={:04o}",
                errno_of(&r),
                held_mode,
                path_mode
            ),
        );
        // stat readback carries the stored attributes.
        set_path(&mut t, "/f.txt", &al(ATTR_CMN_ACCESSMASK), &u32_buf(0o640)).unwrap();
        let stat = t.stat("/f.txt").unwrap();
        let a = attrs(&t, "/f.txt");
        rec(
            "stat_readback",
            format!("ok mode={:07o} uid={}", stat.mode, a.uid),
        );
    }

    out
}

#[test]
fn setattrlist_matches_xnu_answers() {
    let observed = run_cases();
    let expected: std::collections::HashMap<&str, &str> = EXPECTED.iter().copied().collect();
    let deviations: std::collections::HashMap<&str, &str> = DEVIATIONS.iter().copied().collect();
    let mut failures: Vec<String> = Vec::new();
    for (case, obs) in &observed {
        match expected.get(case.as_str()) {
            None => failures.push(format!("case {case} has no expected answer")),
            Some(exp) if exp == obs => {
                if deviations.contains_key(case.as_str()) {
                    failures.push(format!(
                        "case {case} now matches XNU but still has a deviation entry"
                    ));
                }
            }
            Some(exp) => {
                if !deviations.contains_key(case.as_str()) {
                    failures.push(format!(
                        "case {case}: expected {exp:?}, observed {obs:?}, no deviation recorded"
                    ));
                }
            }
        }
    }
    for case in deviations.keys() {
        if !expected.contains_key(case) {
            failures.push(format!("deviation names unknown case {case}"));
        }
    }
    for case in expected.keys() {
        if !observed.iter().any(|(c, _)| c == case) {
            failures.push(format!("case {case} was not run"));
        }
    }
    assert!(
        failures.is_empty(),
        "setattrlist probe failures:\n{}",
        failures.join("\n")
    );
}
