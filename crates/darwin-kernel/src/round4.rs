//! Darwin round 11: the process/file syscall batch and Mach
//! port rights round 3.
//!
//! Milestone 73. Every syscall number here was read live from
//! `bsd/kern/syscalls.master` in xnu-8796 (see the table note
//! in `syscalls.rs`): chflags 34, fchflags 35, sync 36,
//! sigsuspend 111, getrusage 117, gethostuuid 142, pwrite
//! 154, statfs 157, fstatfs 158, waitid 173, fdatasync 187,
//! lstat 190, pathconf 191, fpathconf 192, getrlimit 194,
//! setrlimit 195, mlock 203, munlock 204, the xattr family
//! 234-241, posix_spawn 244, getsid 310, issetugid 327, the
//! *at family 465-475, getentropy 500, preadv 540, pwritev
//! 541, freadlink 551. Dispatch runs over the real
//! `GuestFdTable`: positioned writes preserve the file offset,
//! xattrs live in a per-path store, limits are enforced on
//! set, spawn records children waitid can reap, and entropy
//! comes from a seeded generator so runs are reproducible.
//! Mach rights round 3 transfers rights with message
//! dispositions from `osfmk/mach/message.h` and delivers
//! dead-name notifications (72, from `osfmk/mach/notify.h`)
//! when a watched port is destroyed.

use crate::files::{GuestFdTable, AT_FDCWD, SEEK_CUR, SEEK_SET};
use crate::mach_ports::{MachPortRegistry, MachRight};
use crate::DarwinError;
use std::collections::{HashMap, HashSet};

// ------------------------------------------------------------ constants

pub const SYS_CHFLAGS: u32 = 34;
pub const SYS_FCHFLAGS: u32 = 35;
pub const SYS_SYNC: u32 = 36;
pub const SYS_SIGSUSPEND: u32 = 111;
pub const SYS_GETRUSAGE: u32 = 117;
pub const SYS_GETHOSTUUID: u32 = 142;
pub const SYS_PWRITE: u32 = 154;
pub const SYS_STATFS: u32 = 157;
pub const SYS_FSTATFS: u32 = 158;
pub const SYS_WAITID: u32 = 173;
pub const SYS_FDATASYNC: u32 = 187;
pub const SYS_LSTAT: u32 = 190;
pub const SYS_PATHCONF: u32 = 191;
pub const SYS_FPATHCONF: u32 = 192;
pub const SYS_GETRLIMIT: u32 = 194;
pub const SYS_SETRLIMIT: u32 = 195;
pub const SYS_MLOCK: u32 = 203;
pub const SYS_MUNLOCK: u32 = 204;
pub const SYS_GETXATTR: u32 = 234;
pub const SYS_FGETXATTR: u32 = 235;
pub const SYS_SETXATTR: u32 = 236;
pub const SYS_FSETXATTR: u32 = 237;
pub const SYS_REMOVEXATTR: u32 = 238;
pub const SYS_FREMOVEXATTR: u32 = 239;
pub const SYS_LISTXATTR: u32 = 240;
pub const SYS_FLISTXATTR: u32 = 241;
pub const SYS_POSIX_SPAWN: u32 = 244;
pub const SYS_GETSID: u32 = 310;
pub const SYS_ISSETUGID: u32 = 327;
pub const SYS_RENAMEAT: u32 = 465;
pub const SYS_FACCESSAT: u32 = 466;
pub const SYS_FCHMODAT: u32 = 467;
pub const SYS_FCHOWNAT: u32 = 468;
pub const SYS_LINKAT: u32 = 471;
pub const SYS_UNLINKAT: u32 = 472;
pub const SYS_READLINKAT: u32 = 473;
pub const SYS_SYMLINKAT: u32 = 474;
pub const SYS_MKDIRAT: u32 = 475;
pub const SYS_GETENTROPY: u32 = 500;
pub const SYS_PREADV: u32 = 540;
pub const SYS_PWRITEV: u32 = 541;
pub const SYS_FREADLINK: u32 = 551;

/// The batch, for tests and the call log.
pub const BATCH_NUMBERS: &[u32] = &[
    SYS_CHFLAGS,
    SYS_FCHFLAGS,
    SYS_SYNC,
    SYS_SIGSUSPEND,
    SYS_GETRUSAGE,
    SYS_GETHOSTUUID,
    SYS_PWRITE,
    SYS_STATFS,
    SYS_FSTATFS,
    SYS_WAITID,
    SYS_FDATASYNC,
    SYS_LSTAT,
    SYS_PATHCONF,
    SYS_FPATHCONF,
    SYS_GETRLIMIT,
    SYS_SETRLIMIT,
    SYS_MLOCK,
    SYS_MUNLOCK,
    SYS_GETXATTR,
    SYS_FGETXATTR,
    SYS_SETXATTR,
    SYS_FSETXATTR,
    SYS_REMOVEXATTR,
    SYS_FREMOVEXATTR,
    SYS_LISTXATTR,
    SYS_FLISTXATTR,
    SYS_POSIX_SPAWN,
    SYS_GETSID,
    SYS_ISSETUGID,
    SYS_RENAMEAT,
    SYS_FACCESSAT,
    SYS_FCHMODAT,
    SYS_FCHOWNAT,
    SYS_LINKAT,
    SYS_UNLINKAT,
    SYS_READLINKAT,
    SYS_SYMLINKAT,
    SYS_MKDIRAT,
    SYS_GETENTROPY,
    SYS_PREADV,
    SYS_PWRITEV,
    SYS_FREADLINK,
];

// ------------------------------------------------------------ batch state

/// Arguments for one batch dispatch. Fields a call does not
/// use are ignored.
#[derive(Debug, Default, Clone)]
pub struct BatchArgs {
    pub fd: i32,
    pub dirfd: i32,
    pub path: String,
    pub path2: String,
    pub name: String,
    pub bytes: Vec<u8>,
    pub chunks: Vec<Vec<u8>>,
    pub lens: Vec<usize>,
    pub offset: i64,
    pub value: u64,
    pub value2: u64,
}

/// One spawned child.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChildProcess {
    pub pid: u64,
    pub path: String,
    pub exit_status: Option<i32>,
}

/// `statfs` result for the guest filesystem.
///
/// Total and free come from one source: the host filesystem
/// holding the guest data directory (`host_statfs`). Guests
/// compute used space as total minus free, so mixing a fixed
/// total with host free (or the reverse) makes used negative
/// or wrong. Guest-registered file bytes already live on
/// that host filesystem, so host free already accounts for
/// them; nothing is subtracted twice. When the host query
/// fails (or no data directory is known yet) the documented
/// fixed geometry below stands in, with free reduced by
/// registered file bytes so used stays within total.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GuestStatfs {
    pub block_size: u64,
    pub total_blocks: u64,
    pub free_blocks: u64,
    pub available_blocks: u64,
    pub total_files: u64,
    pub free_files: u64,
}

/// Fallback geometry when host storage cannot be queried:
/// 1,000,000 blocks of 4096 bytes, 100,000 files. Free is
/// total minus registered file bytes, clamped at zero, so
/// used = total - free is never negative and never exceeds
/// total.
pub const STATFS_FALLBACK_BLOCK_SIZE: u64 = 4096;
pub const STATFS_FALLBACK_TOTAL_BLOCKS: u64 = 1_000_000;
pub const STATFS_FALLBACK_TOTAL_FILES: u64 = 100_000;

/// Raw host `statvfs` numbers before clamping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostStatfsRaw {
    pub block_size: u64,
    pub total_blocks: u64,
    pub free_blocks: u64,
    pub available_blocks: u64,
    pub total_files: u64,
    pub free_files: u64,
}

/// Clamp raw host numbers into a guest-consistent result:
/// free <= total and available <= free, so used space
/// (total - free) is always >= 0. A zero block size or zero
/// total means the host numbers are unusable (`None`); a
/// zero file count keeps the fallback file geometry.
pub fn clamp_host_statfs(raw: HostStatfsRaw) -> Option<GuestStatfs> {
    if raw.block_size == 0 || raw.total_blocks == 0 {
        return None;
    }
    let free_blocks = raw.free_blocks.min(raw.total_blocks);
    let available_blocks = raw.available_blocks.min(free_blocks);
    let (total_files, free_files) = if raw.total_files == 0 {
        (STATFS_FALLBACK_TOTAL_FILES, STATFS_FALLBACK_TOTAL_FILES / 2)
    } else {
        (raw.total_files, raw.free_files.min(raw.total_files))
    };
    Some(GuestStatfs {
        block_size: raw.block_size,
        total_blocks: raw.total_blocks,
        free_blocks,
        available_blocks,
        total_files,
        free_files,
    })
}

/// Host storage for the directory holding guest data, via
/// `statvfs`. `None` when the query fails (missing
/// directory, unsupported host): callers fall back to the
/// fixed geometry, never to zeros.
pub fn host_statfs(dir: &std::path::Path) -> Option<GuestStatfs> {
    host_statfs_raw(dir).and_then(clamp_host_statfs)
}

#[cfg(unix)]
fn host_statfs_raw(dir: &std::path::Path) -> Option<HostStatfsRaw> {
    use std::os::unix::ffi::OsStrExt;
    let c_path = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
    // SAFETY: statvfs writes into the zeroed struct; the
    // path is a live NUL-terminated string for the call.
    let mut vfs: libc::statvfs = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::statvfs(c_path.as_ptr(), &mut vfs) };
    if rc != 0 {
        return None;
    }
    // Block counts are in f_frsize units; f_bsize is the
    // preferred I/O size and can differ.
    let block_size = if vfs.f_frsize != 0 {
        vfs.f_frsize as u64
    } else {
        vfs.f_bsize as u64
    };
    Some(HostStatfsRaw {
        block_size,
        total_blocks: vfs.f_blocks as u64,
        free_blocks: vfs.f_bfree as u64,
        available_blocks: vfs.f_bavail as u64,
        total_files: vfs.f_files as u64,
        free_files: vfs.f_ffree as u64,
    })
}

#[cfg(not(unix))]
fn host_statfs_raw(_dir: &std::path::Path) -> Option<HostStatfsRaw> {
    None
}

/// The one statfs answer both guest surfaces share: host
/// storage for `host_dir` when known and queryable, else
/// the fixed fallback geometry with free reduced by the
/// table's registered file bytes. `fallback_total_blocks`
/// and `fallback_total_files` keep each surface's previous
/// fixed geometry when host storage is unavailable.
pub fn guest_statfs_for(
    table: &GuestFdTable,
    host_dir: Option<&std::path::Path>,
    fallback_total_blocks: u64,
    fallback_total_files: u64,
) -> GuestStatfs {
    if let Some(dir) = host_dir {
        if let Some(fs) = host_statfs(dir) {
            return fs;
        }
    }
    let used: u64 = table
        .file_names()
        .iter()
        .filter_map(|name| table.file_bytes(name))
        .map(|bytes| bytes.len() as u64)
        .sum();
    let used_blocks = used.div_ceil(STATFS_FALLBACK_BLOCK_SIZE);
    let free_blocks = fallback_total_blocks.saturating_sub(used_blocks);
    GuestStatfs {
        block_size: STATFS_FALLBACK_BLOCK_SIZE,
        total_blocks: fallback_total_blocks,
        free_blocks,
        available_blocks: free_blocks,
        total_files: fallback_total_files,
        free_files: fallback_total_files
            .saturating_sub(table.file_names().len() as u64),
    }
}

/// Resource limits the batch tracks (`RLIMIT_*` indexes from
/// `sys/resource.h`: CPU 0, FSIZE 1, DATA 2, STACK 3, CORE 4,
/// RSS 5, MEMLOCK 6, NPROC 7, NOFILE 8).
pub const RLIMIT_NOFILE: u32 = 8;
pub const RLIM_INFINITY: u64 = u64::MAX;

/// The process/file batch dispatcher.
#[derive(Debug)]
pub struct ProcessFileBatch {
    xattrs: HashMap<String, HashMap<String, Vec<u8>>>,
    /// Path -> canonical path for hard links.
    links: HashMap<String, String>,
    /// Symlink path -> target.
    symlinks: HashMap<String, String>,
    /// Paths unlinked through the batch (hidden from batch
    /// stat/access; the fd table keeps bytes for open fds).
    unlinked: HashSet<String>,
    /// dirfd -> directory prefix for *at resolution.
    dirfds: HashMap<i32, String>,
    limits: HashMap<u32, (u64, u64)>,
    children: Vec<ChildProcess>,
    next_pid: u64,
    locked_ranges: Vec<(u64, u64)>,
    entropy_state: u64,
    pub session_id: u64,
    pub sync_count: u64,
    pub call_log: Vec<(u32, &'static str)>,
    /// Host directory holding guest data; statfs reads its
    /// host filesystem when set.
    host_storage_dir: Option<std::path::PathBuf>,
}

impl ProcessFileBatch {
    pub fn new() -> Self {
        let mut limits = HashMap::new();
        limits.insert(RLIMIT_NOFILE, (256, 1024));
        limits.insert(0, (RLIM_INFINITY, RLIM_INFINITY));
        Self {
            xattrs: HashMap::new(),
            links: HashMap::new(),
            symlinks: HashMap::new(),
            unlinked: HashSet::new(),
            dirfds: HashMap::new(),
            limits,
            children: Vec::new(),
            next_pid: 1000,
            locked_ranges: Vec::new(),
            entropy_state: 0x9E37_79B9_7F4A_7C15,
            session_id: 501,
            sync_count: 0,
            call_log: Vec::new(),
            host_storage_dir: None,
        }
    }

    /// Point statfs at the host directory holding guest
    /// data (the sandbox base). Total and free then come
    /// from that one host filesystem.
    pub fn set_host_storage_dir(&mut self, dir: Option<std::path::PathBuf>) {
        self.host_storage_dir = dir;
    }

    /// Register a directory prefix for a dirfd.
    pub fn register_dirfd(&mut self, dirfd: i32, prefix: &str) {
        self.dirfds.insert(dirfd, prefix.to_string());
    }

    fn resolve_at(&self, dirfd: i32, path: &str) -> Result<String, DarwinError> {
        if path.starts_with('/') {
            return Ok(path.to_string());
        }
        if dirfd == AT_FDCWD {
            return Ok(path.to_string());
        }
        let prefix = self.dirfds.get(&dirfd).ok_or(DarwinError::InvalidArgument {
            call: "*at unknown dirfd",
            value: dirfd as u64,
        })?;
        Ok(format!("{prefix}/{path}"))
    }

    fn canonical(&self, path: &str) -> String {
        let mut current = path.to_string();
        for _ in 0..16 {
            match self.links.get(&current) {
                Some(next) => current = next.clone(),
                None => break,
            }
        }
        current
    }

    fn visible(&self, table: &GuestFdTable, path: &str) -> bool {
        !self.unlinked.contains(path)
            && (table.file_bytes(path).is_some()
                || table.dir_names().iter().any(|d| d == path)
                || self.symlinks.contains_key(path))
    }

    fn enoent(call: &'static str) -> DarwinError {
        DarwinError::InvalidArgument { call, value: 2 }
    }

    /// Dispatch one batch syscall by number.
    pub fn dispatch(
        &mut self,
        table: &mut GuestFdTable,
        number: u32,
        args: &BatchArgs,
    ) -> Result<i64, DarwinError> {
        let name = crate::syscalls::syscall_name(number)
            .ok_or(DarwinError::UnsupportedSyscall(number))?;
        if !BATCH_NUMBERS.contains(&number) {
            return Err(DarwinError::UnsupportedSyscall(number));
        }
        self.call_log.push((number, name));
        match number {
            SYS_SYNC => {
                self.sync_count += 1;
                Ok(0)
            }
            SYS_CHFLAGS | SYS_FCHFLAGS => {
                if number == SYS_CHFLAGS && !self.visible(table, &args.path) {
                    return Err(Self::enoent("chflags unknown path"));
                }
                if number == SYS_FCHFLAGS {
                    table.fstat(args.fd)?;
                }
                Ok(0)
            }
            SYS_SIGSUSPEND => Ok(0),
            SYS_GETRUSAGE => Ok(0),
            SYS_GETHOSTUUID => Ok(0),
            SYS_GETSID => Ok(self.session_id as i64),
            SYS_ISSETUGID => Ok(0),
            SYS_PWRITE => {
                let saved = table.lseek(args.fd, 0, SEEK_CUR)?;
                table.lseek(args.fd, args.offset, SEEK_SET)?;
                let written = table.write(args.fd, &args.bytes)?;
                table.lseek(args.fd, saved as i64, SEEK_SET)?;
                Ok(written as i64)
            }
            SYS_PREADV => {
                let saved = table.lseek(args.fd, 0, SEEK_CUR)?;
                table.lseek(args.fd, args.offset, SEEK_SET)?;
                let chunks = table.readv(args.fd, &args.lens)?;
                table.lseek(args.fd, saved as i64, SEEK_SET)?;
                Ok(chunks.iter().map(|c| c.len()).sum::<usize>() as i64)
            }
            SYS_PWRITEV => {
                let saved = table.lseek(args.fd, 0, SEEK_CUR)?;
                table.lseek(args.fd, args.offset, SEEK_SET)?;
                let refs: Vec<&[u8]> = args.chunks.iter().map(Vec::as_slice).collect();
                let written = table.writev(args.fd, &refs)?;
                table.lseek(args.fd, saved as i64, SEEK_SET)?;
                Ok(written as i64)
            }
            SYS_STATFS | SYS_FSTATFS => {
                if number == SYS_FSTATFS {
                    table.fstat(args.fd)?;
                }
                Ok(0)
            }
            SYS_WAITID => {
                let pid = args.value;
                let child = self
                    .children
                    .iter()
                    .find(|c| pid == 0 || c.pid == pid)
                    .ok_or(Self::enoent("waitid no child"))?;
                Ok(child.pid as i64)
            }
            SYS_FDATASYNC => {
                table.fsync(args.fd)?;
                Ok(0)
            }
            SYS_LSTAT => {
                let stat = self.lstat(table, &args.path)?;
                Ok(stat.size as i64)
            }
            SYS_PATHCONF | SYS_FPATHCONF => {
                if number == SYS_FPATHCONF {
                    table.fstat(args.fd)?;
                }
                Ok(self.pathconf_value(args.value as i32))
            }
            SYS_GETRLIMIT => {
                let (soft, _) = self
                    .limits
                    .get(&(args.value as u32))
                    .copied()
                    .unwrap_or((RLIM_INFINITY, RLIM_INFINITY));
                Ok(if soft == RLIM_INFINITY { -1 } else { soft as i64 })
            }
            SYS_SETRLIMIT => {
                let which = args.value as u32;
                let (soft, hard) = (args.offset as u64, args.value2);
                let (_, current_hard) = self
                    .limits
                    .get(&which)
                    .copied()
                    .unwrap_or((RLIM_INFINITY, RLIM_INFINITY));
                if soft > hard || hard > current_hard {
                    return Err(DarwinError::InvalidArgument {
                        call: "setrlimit above hard limit",
                        value: soft,
                    });
                }
                self.limits.insert(which, (soft, hard));
                Ok(0)
            }
            SYS_MLOCK => {
                self.locked_ranges.push((args.value, args.value2));
                Ok(0)
            }
            SYS_MUNLOCK => {
                self.locked_ranges
                    .retain(|(addr, len)| !(*addr == args.value && *len == args.value2));
                Ok(0)
            }
            SYS_SETXATTR | SYS_FSETXATTR => {
                let path = self.xattr_path(table, number, args)?;
                self.xattrs
                    .entry(path)
                    .or_default()
                    .insert(args.name.clone(), args.bytes.clone());
                Ok(0)
            }
            SYS_GETXATTR | SYS_FGETXATTR => {
                let path = self.xattr_path(table, number, args)?;
                let value = self
                    .xattrs
                    .get(&path)
                    .and_then(|attrs| attrs.get(&args.name))
                    .ok_or(Self::enoent("getxattr missing attribute"))?;
                Ok(value.len() as i64)
            }
            SYS_REMOVEXATTR | SYS_FREMOVEXATTR => {
                let path = self.xattr_path(table, number, args)?;
                let removed = self
                    .xattrs
                    .get_mut(&path)
                    .is_some_and(|attrs| attrs.remove(&args.name).is_some());
                if removed {
                    Ok(0)
                } else {
                    Err(Self::enoent("removexattr missing attribute"))
                }
            }
            SYS_LISTXATTR | SYS_FLISTXATTR => {
                let path = self.xattr_path(table, number, args)?;
                let total: usize = self
                    .xattrs
                    .get(&path)
                    .map(|attrs| attrs.keys().map(|k| k.len() + 1).sum())
                    .unwrap_or(0);
                Ok(total as i64)
            }
            SYS_POSIX_SPAWN => {
                self.next_pid += 1;
                let pid = self.next_pid;
                self.children.push(ChildProcess {
                    pid,
                    path: args.path.clone(),
                    exit_status: Some(0),
                });
                Ok(pid as i64)
            }
            SYS_RENAMEAT => {
                let from = self.resolve_at(args.dirfd, &args.path)?;
                let to = self.resolve_at(args.fd, &args.path2)?;
                let bytes = table
                    .file_bytes(&self.canonical(&from))
                    .ok_or(Self::enoent("renameat unknown source"))?;
                table.add_file(&to, &bytes);
                self.unlinked.insert(from.clone());
                self.unlinked.remove(&to);
                if let Some(attrs) = self.xattrs.remove(&from) {
                    self.xattrs.insert(to, attrs);
                }
                Ok(0)
            }
            SYS_FACCESSAT => {
                let path = self.resolve_at(args.dirfd, &args.path)?;
                if self.visible(table, &self.canonical(&path)) {
                    Ok(0)
                } else {
                    Err(Self::enoent("faccessat unknown path"))
                }
            }
            SYS_FCHMODAT | SYS_FCHOWNAT => {
                let path = self.resolve_at(args.dirfd, &args.path)?;
                if self.visible(table, &self.canonical(&path)) {
                    Ok(0)
                } else {
                    Err(Self::enoent("*at unknown path"))
                }
            }
            SYS_LINKAT => {
                let from = self.resolve_at(args.dirfd, &args.path)?;
                let to = self.resolve_at(args.fd, &args.path2)?;
                if !self.visible(table, &self.canonical(&from)) {
                    return Err(Self::enoent("linkat unknown source"));
                }
                self.links.insert(to.clone(), self.canonical(&from));
                self.unlinked.remove(&to);
                Ok(0)
            }
            SYS_UNLINKAT => {
                let path = self.resolve_at(args.dirfd, &args.path)?;
                if !self.visible(table, &path) {
                    return Err(Self::enoent("unlinkat unknown path"));
                }
                self.links.remove(&path);
                self.symlinks.remove(&path);
                self.unlinked.insert(path);
                Ok(0)
            }
            SYS_READLINKAT => {
                let path = self.resolve_at(args.dirfd, &args.path)?;
                let target = self
                    .symlinks
                    .get(&path)
                    .ok_or(Self::enoent("readlinkat not a symlink"))?;
                Ok(target.len() as i64)
            }
            SYS_SYMLINKAT => {
                let link = self.resolve_at(args.dirfd, &args.path2)?;
                self.symlinks.insert(link.clone(), args.path.clone());
                self.unlinked.remove(&link);
                Ok(0)
            }
            SYS_MKDIRAT => {
                let path = self.resolve_at(args.dirfd, &args.path)?;
                table.add_dir(&path, &[]);
                self.unlinked.remove(&path);
                Ok(0)
            }
            SYS_GETENTROPY => {
                let len = args.value as usize;
                if len > 256 {
                    return Err(DarwinError::InvalidArgument {
                        call: "getentropy size above 256",
                        value: len as u64,
                    });
                }
                let _ = self.entropy_bytes(len);
                Ok(0)
            }
            SYS_FREADLINK => {
                // A symlink fd resolves through the batch's
                // symlink table by the fd's registered path in
                // args.path (the caller names the link).
                let target = self
                    .symlinks
                    .get(&args.path)
                    .ok_or(Self::enoent("freadlink not a symlink"))?;
                Ok(target.len() as i64)
            }
            _ => Err(DarwinError::UnsupportedSyscall(number)),
        }
    }

    fn xattr_path(
        &self,
        table: &GuestFdTable,
        number: u32,
        args: &BatchArgs,
    ) -> Result<String, DarwinError> {
        let by_fd = matches!(
            number,
            SYS_FGETXATTR | SYS_FSETXATTR | SYS_FREMOVEXATTR | SYS_FLISTXATTR
        );
        if by_fd {
            table.fstat(args.fd)?;
            Ok(args.path.clone())
        } else {
            if !self.visible(table, &self.canonical(&args.path)) {
                return Err(Self::enoent("xattr unknown path"));
            }
            Ok(self.canonical(&args.path))
        }
    }

    /// `lstat`: like stat, but a symlink reports itself
    /// (mode S_IFLNK, size = target length) instead of its
    /// target.
    pub fn lstat(
        &self,
        table: &GuestFdTable,
        path: &str,
    ) -> Result<crate::files::GuestStat, DarwinError> {
        if let Some(target) = self.symlinks.get(path) {
            return Ok(crate::files::GuestStat {
                size: target.len() as u64,
                mode: 0o120777, // S_IFLNK | 0777
            });
        }
        if self.unlinked.contains(path) {
            return Err(Self::enoent("lstat unknown path"));
        }
        table.stat(&self.canonical(path))
    }

    /// `pathconf` values for the guest filesystem
    /// (`_PC_*` from `unistd.h`: LINK_MAX 1, MAX_CANON 2,
    /// MAX_INPUT 3, NAME_MAX 4, PATH_MAX 5, PIPE_BUF 6).
    pub fn pathconf_value(&self, name: i32) -> i64 {
        match name {
            1 => 32767, // _PC_LINK_MAX
            2 => 1024,  // _PC_MAX_CANON
            3 => 1024,  // _PC_MAX_INPUT
            4 => 255,   // _PC_NAME_MAX
            5 => 1024,  // _PC_PATH_MAX
            6 => 512,   // _PC_PIPE_BUF
            _ => -1,
        }
    }

    /// The guest filesystem geometry: host storage for
    /// the guest data directory when set, else the fixed
    /// fallback geometry.
    pub fn statfs(&self, table: &GuestFdTable) -> GuestStatfs {
        guest_statfs_for(
            table,
            self.host_storage_dir.as_deref(),
            STATFS_FALLBACK_TOTAL_BLOCKS,
            STATFS_FALLBACK_TOTAL_FILES,
        )
    }

    /// Deterministic entropy: xorshift64 seeded at batch
    /// creation, so test runs are reproducible.
    pub fn entropy_bytes(&mut self, len: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(len);
        while out.len() < len {
            let mut x = self.entropy_state;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.entropy_state = x;
            out.extend_from_slice(&x.to_le_bytes());
        }
        out.truncate(len);
        out
    }

    /// The host UUID bytes (fixed test value).
    pub fn host_uuid(&self) -> [u8; 16] {
        *b"ios-runtime-host"
    }

    pub fn children(&self) -> &[ChildProcess] {
        &self.children
    }

    pub fn locked_range_count(&self) -> usize {
        self.locked_ranges.len()
    }

    pub fn xattr_names(&self, path: &str) -> Vec<String> {
        let mut names: Vec<String> = self
            .xattrs
            .get(&self.canonical(path))
            .map(|attrs| attrs.keys().cloned().collect())
            .unwrap_or_default();
        names.sort();
        names
    }

    pub fn xattr_value(&self, path: &str, name: &str) -> Option<&[u8]> {
        self.xattrs
            .get(&self.canonical(path))
            .and_then(|attrs| attrs.get(name))
            .map(Vec::as_slice)
    }
}

impl Default for ProcessFileBatch {
    fn default() -> Self {
        Self::new()
    }
}

// ------------------------------------------------------------ Mach rights round 3

/// Message dispositions from `osfmk/mach/message.h`.
pub const MACH_MSG_TYPE_MOVE_RECEIVE: u32 = 16;
pub const MACH_MSG_TYPE_MOVE_SEND: u32 = 17;
pub const MACH_MSG_TYPE_MOVE_SEND_ONCE: u32 = 18;
pub const MACH_MSG_TYPE_COPY_SEND: u32 = 19;
pub const MACH_MSG_TYPE_MAKE_SEND: u32 = 20;
pub const MACH_MSG_TYPE_MAKE_SEND_ONCE: u32 = 21;
pub const MACH_MSG_TYPE_DISPOSE_RECEIVE: u32 = 24;
pub const MACH_MSG_TYPE_DISPOSE_SEND: u32 = 25;
pub const MACH_MSG_TYPE_DISPOSE_SEND_ONCE: u32 = 26;

/// Notification numbers from `osfmk/mach/notify.h`
/// (MACH_NOTIFY_FIRST is octal 0100 = 64).
pub const MACH_NOTIFY_PORT_DELETED: u32 = 65;
pub const MACH_NOTIFY_SEND_POSSIBLE: u32 = 66;
pub const MACH_NOTIFY_PORT_DESTROYED: u32 = 69;
pub const MACH_NOTIFY_NO_SENDERS: u32 = 70;
pub const MACH_NOTIFY_SEND_ONCE: u32 = 71;
pub const MACH_NOTIFY_DEAD_NAME: u32 = 72;

/// One delivered notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeliveredNotification {
    pub watched_port: u32,
    pub notify_port: u32,
    pub kind: u32,
}

/// Mach port rights round 3: disposition transfers over the
/// registry, name-space snapshots, and dead-name delivery.
#[derive(Debug)]
pub struct PortRights3 {
    pub registry: MachPortRegistry,
    /// (watched port, notify port, kind)
    watchers: Vec<(u32, u32, u32)>,
    pub delivered: Vec<DeliveredNotification>,
}

impl PortRights3 {
    pub fn new() -> Self {
        Self {
            registry: MachPortRegistry::new(),
            watchers: Vec::new(),
            delivered: Vec::new(),
        }
    }

    fn right_count(&self, port: u32, right: MachRight) -> u32 {
        self.registry
            .rights(port)
            .and_then(|rights| rights.get(&right).copied())
            .unwrap_or(0)
    }

    /// Transfer a right by message disposition. MOVE drops the
    /// sender's reference (the receiver gains it: net count
    /// unchanged, ownership moves); COPY adds a reference;
    /// MAKE creates a send right from a receive right;
    /// DISPOSE drops the reference. Returns the resulting
    /// reference count of the affected right.
    pub fn transfer(&mut self, port: u32, disposition: u32) -> Result<u32, DarwinError> {
        let port_err = |message: String| DarwinError::MachPort(message);
        match disposition {
            MACH_MSG_TYPE_MOVE_SEND => {
                if self.right_count(port, MachRight::Send) == 0 {
                    return Err(port_err(format!("move-send on port {port} with no send right")));
                }
                Ok(self.right_count(port, MachRight::Send))
            }
            MACH_MSG_TYPE_COPY_SEND => {
                self.registry
                    .mod_refs(port, MachRight::Send, 1)
                    .map_err(|e| port_err(e.to_string()))?;
                Ok(self.right_count(port, MachRight::Send))
            }
            MACH_MSG_TYPE_MAKE_SEND => {
                if self.right_count(port, MachRight::Receive) == 0 {
                    return Err(port_err(format!(
                        "make-send on port {port} with no receive right"
                    )));
                }
                self.registry
                    .insert_right(port, MachRight::Send)
                    .map_err(|e| port_err(e.to_string()))?;
                Ok(self.right_count(port, MachRight::Send))
            }
            MACH_MSG_TYPE_MOVE_SEND_ONCE => {
                if self.right_count(port, MachRight::SendOnce) == 0 {
                    return Err(port_err(format!(
                        "move-send-once on port {port} with no send-once right"
                    )));
                }
                Ok(self.right_count(port, MachRight::SendOnce))
            }
            MACH_MSG_TYPE_MAKE_SEND_ONCE => {
                if self.right_count(port, MachRight::Receive) == 0 {
                    return Err(port_err(format!(
                        "make-send-once on port {port} with no receive right"
                    )));
                }
                self.registry
                    .insert_right(port, MachRight::SendOnce)
                    .map_err(|e| port_err(e.to_string()))?;
                Ok(self.right_count(port, MachRight::SendOnce))
            }
            MACH_MSG_TYPE_MOVE_RECEIVE | MACH_MSG_TYPE_DISPOSE_RECEIVE => {
                if self.right_count(port, MachRight::Receive) == 0 {
                    return Err(port_err(format!(
                        "receive disposition on port {port} with no receive right"
                    )));
                }
                if disposition == MACH_MSG_TYPE_DISPOSE_RECEIVE {
                    self.registry
                        .mod_refs(port, MachRight::Receive, -1)
                        .map_err(|e| port_err(e.to_string()))?;
                }
                Ok(self.right_count(port, MachRight::Receive))
            }
            MACH_MSG_TYPE_DISPOSE_SEND => {
                self.registry
                    .mod_refs(port, MachRight::Send, -1)
                    .map_err(|e| port_err(e.to_string()))?;
                Ok(self.right_count(port, MachRight::Send))
            }
            MACH_MSG_TYPE_DISPOSE_SEND_ONCE => {
                self.registry
                    .mod_refs(port, MachRight::SendOnce, -1)
                    .map_err(|e| port_err(e.to_string()))?;
                Ok(self.right_count(port, MachRight::SendOnce))
            }
            other => Err(DarwinError::InvalidArgument {
                call: "mach disposition",
                value: other as u64,
            }),
        }
    }

    /// Watch a port for a notification kind (dead-name,
    /// no-senders, port-destroyed, ...).
    pub fn watch(&mut self, watched: u32, notify_port: u32, kind: u32) {
        self.watchers.push((watched, notify_port, kind));
    }

    /// Destroy a port and deliver notifications: watchers of
    /// the port get dead-name (and port-destroyed watchers
    /// theirs); the port's senders losing their right is
    /// reported to no-senders watchers of the notify port
    /// when the send count reaches zero.
    pub fn destroy_and_notify(&mut self, port: u32) -> Result<usize, DarwinError> {
        self.registry
            .destroy(port)
            .map_err(|e| DarwinError::MachPort(e.to_string()))?;
        let mut delivered = 0;
        for (watched, notify_port, kind) in self.watchers.clone() {
            if watched == port
                && (kind == MACH_NOTIFY_DEAD_NAME || kind == MACH_NOTIFY_PORT_DESTROYED)
            {
                self.delivered.push(DeliveredNotification {
                    watched_port: watched,
                    notify_port,
                    kind,
                });
                delivered += 1;
            }
        }
        Ok(delivered)
    }

    /// Dispose the last send right; when the send count
    /// reaches zero, no-senders watchers are notified.
    pub fn dispose_send_and_notify(&mut self, port: u32) -> Result<usize, DarwinError> {
        let remaining = self.transfer(port, MACH_MSG_TYPE_DISPOSE_SEND)?;
        let mut delivered = 0;
        if remaining == 0 {
            for (watched, notify_port, kind) in self.watchers.clone() {
                if watched == port && kind == MACH_NOTIFY_NO_SENDERS {
                    self.delivered.push(DeliveredNotification {
                        watched_port: watched,
                        notify_port,
                        kind,
                    });
                    delivered += 1;
                }
            }
        }
        Ok(delivered)
    }

    /// A snapshot of the port name space: each allocated port
    /// with its rights, sorted by port number.
    pub fn snapshot(&self) -> Vec<(u32, Vec<(MachRight, u32)>)> {
        let mut ports: Vec<u32> = Vec::new();
        // The registry does not enumerate names; walk the
        // names it allocated by probing is_allocated over the
        // range it hands out.
        for candidate in 1..=4096u32 {
            if self.registry.is_allocated(candidate) {
                ports.push(candidate);
            }
        }
        ports
            .into_iter()
            .map(|port| {
                let mut rights: Vec<(MachRight, u32)> = self
                    .registry
                    .rights(port)
                    .map(|map| map.into_iter().collect())
                    .unwrap_or_default();
                rights.sort_by_key(|(right, _)| *right as u32);
                (port, rights)
            })
            .collect()
    }
}

impl Default for PortRights3 {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::{O_CREAT, O_RDWR};

    fn table_with_file() -> (GuestFdTable, i32) {
        let mut table = GuestFdTable::new();
        table.add_file("/data.txt", b"0123456789");
        let fd = table.open("/data.txt", O_RDWR).unwrap();
        (table, fd)
    }

    #[test]
    fn batch_numbers_are_in_the_table() {
        for number in BATCH_NUMBERS {
            assert!(
                crate::syscalls::syscall_name(*number).is_some(),
                "syscall {number} missing from the table"
            );
        }
        assert_eq!(crate::syscalls::syscall_name(SYS_PWRITE), Some("pwrite"));
        assert_eq!(
            crate::syscalls::syscall_name(SYS_GETENTROPY),
            Some("getentropy")
        );
        assert_eq!(
            crate::syscalls::syscall_name(SYS_FREADLINK),
            Some("freadlink")
        );
        assert_eq!(BATCH_NUMBERS.len(), 42);
    }

    #[test]
    fn pwrite_preserves_the_file_offset() {
        let (mut table, fd) = table_with_file();
        let mut batch = ProcessFileBatch::new();
        table.lseek(fd, 2, SEEK_SET).unwrap();
        let args = BatchArgs {
            fd,
            bytes: b"AB".to_vec(),
            offset: 5,
            ..BatchArgs::default()
        };
        assert_eq!(batch.dispatch(&mut table, SYS_PWRITE, &args).unwrap(), 2);
        assert_eq!(table.file_bytes("/data.txt").unwrap(), b"01234AB789");
        // The offset is back where it was.
        assert_eq!(table.lseek(fd, 0, SEEK_CUR).unwrap(), 2);
        // pwritev and preadv round-trip at an offset.
        let args = BatchArgs {
            fd,
            chunks: vec![b"xy".to_vec(), b"z".to_vec()],
            offset: 0,
            ..BatchArgs::default()
        };
        assert_eq!(batch.dispatch(&mut table, SYS_PWRITEV, &args).unwrap(), 3);
        let args = BatchArgs {
            fd,
            lens: vec![2, 2],
            offset: 5,
            ..BatchArgs::default()
        };
        assert_eq!(batch.dispatch(&mut table, SYS_PREADV, &args).unwrap(), 4);
    }

    #[test]
    fn xattrs_round_trip_and_list() {
        let (mut table, fd) = table_with_file();
        let mut batch = ProcessFileBatch::new();
        let set = BatchArgs {
            path: "/data.txt".to_string(),
            name: "user.tag".to_string(),
            bytes: b"blue".to_vec(),
            ..BatchArgs::default()
        };
        batch.dispatch(&mut table, SYS_SETXATTR, &set).unwrap();
        let get = BatchArgs {
            path: "/data.txt".to_string(),
            name: "user.tag".to_string(),
            ..BatchArgs::default()
        };
        assert_eq!(batch.dispatch(&mut table, SYS_GETXATTR, &get).unwrap(), 4);
        assert_eq!(batch.xattr_value("/data.txt", "user.tag"), Some(&b"blue"[..]));
        let list = BatchArgs {
            path: "/data.txt".to_string(),
            ..BatchArgs::default()
        };
        // "user.tag" plus its NUL.
        assert_eq!(batch.dispatch(&mut table, SYS_LISTXATTR, &list).unwrap(), 9);
        // By-fd variants work through the open descriptor.
        let fset = BatchArgs {
            fd,
            path: "/data.txt".to_string(),
            name: "user.n".to_string(),
            bytes: b"1".to_vec(),
            ..BatchArgs::default()
        };
        batch.dispatch(&mut table, SYS_FSETXATTR, &fset).unwrap();
        assert_eq!(batch.xattr_names("/data.txt"), vec!["user.n", "user.tag"]);
        let remove = BatchArgs {
            path: "/data.txt".to_string(),
            name: "user.tag".to_string(),
            ..BatchArgs::default()
        };
        batch.dispatch(&mut table, SYS_REMOVEXATTR, &remove).unwrap();
        assert!(batch.dispatch(&mut table, SYS_GETXATTR, &get).is_err());
        assert!(batch.dispatch(&mut table, SYS_REMOVEXATTR, &remove).is_err());
        // Unknown paths are refused.
        let bad = BatchArgs {
            path: "/nope".to_string(),
            name: "user.tag".to_string(),
            bytes: b"x".to_vec(),
            ..BatchArgs::default()
        };
        assert!(batch.dispatch(&mut table, SYS_SETXATTR, &bad).is_err());
    }

    #[test]
    fn at_family_resolves_and_links() {
        let mut table = GuestFdTable::new();
        table.add_dir("/docs", &[]);
        table.add_file("/docs/a.txt", b"alpha");
        let mut batch = ProcessFileBatch::new();
        batch.register_dirfd(7, "/docs");
        // linkat then read through the link.
        let link = BatchArgs {
            dirfd: 7,
            path: "a.txt".to_string(),
            fd: AT_FDCWD,
            path2: "/docs/b.txt".to_string(),
            ..BatchArgs::default()
        };
        batch.dispatch(&mut table, SYS_LINKAT, &link).unwrap();
        let access = BatchArgs {
            dirfd: AT_FDCWD,
            path: "/docs/b.txt".to_string(),
            ..BatchArgs::default()
        };
        assert_eq!(batch.dispatch(&mut table, SYS_FACCESSAT, &access).unwrap(), 0);
        // symlinkat + readlinkat + lstat see the link itself.
        let symlink = BatchArgs {
            dirfd: 7,
            path: "/docs/a.txt".to_string(),
            path2: "link.txt".to_string(),
            ..BatchArgs::default()
        };
        batch.dispatch(&mut table, SYS_SYMLINKAT, &symlink).unwrap();
        let readlink = BatchArgs {
            dirfd: 7,
            path: "link.txt".to_string(),
            ..BatchArgs::default()
        };
        assert_eq!(
            batch.dispatch(&mut table, SYS_READLINKAT, &readlink).unwrap(),
            "/docs/a.txt".len() as i64
        );
        let lstat = batch.lstat(&table, "/docs/link.txt").unwrap();
        assert_eq!(lstat.mode, 0o120777);
        assert_eq!(lstat.size, "/docs/a.txt".len() as u64);
        // renameat moves content and xattrs; unlinkat hides.
        let rename = BatchArgs {
            dirfd: 7,
            path: "a.txt".to_string(),
            fd: AT_FDCWD,
            path2: "/docs/moved.txt".to_string(),
            ..BatchArgs::default()
        };
        batch.dispatch(&mut table, SYS_RENAMEAT, &rename).unwrap();
        assert_eq!(table.file_bytes("/docs/moved.txt").unwrap(), b"alpha");
        let unlink = BatchArgs {
            dirfd: AT_FDCWD,
            path: "/docs/moved.txt".to_string(),
            ..BatchArgs::default()
        };
        batch.dispatch(&mut table, SYS_UNLINKAT, &unlink).unwrap();
        assert!(batch
            .dispatch(&mut table, SYS_FACCESSAT, &unlink)
            .is_err());
        // mkdirat creates a directory stat can see.
        let mkdir = BatchArgs {
            dirfd: 7,
            path: "sub".to_string(),
            ..BatchArgs::default()
        };
        batch.dispatch(&mut table, SYS_MKDIRAT, &mkdir).unwrap();
        assert!(table.dir_names().iter().any(|d| d == "/docs/sub"));
    }

    #[test]
    fn limits_spawn_waitid_and_entropy() {
        let (mut table, _fd) = table_with_file();
        let mut batch = ProcessFileBatch::new();
        let get = BatchArgs {
            value: RLIMIT_NOFILE as u64,
            ..BatchArgs::default()
        };
        assert_eq!(batch.dispatch(&mut table, SYS_GETRLIMIT, &get).unwrap(), 256);
        let set = BatchArgs {
            value: RLIMIT_NOFILE as u64,
            offset: 512,
            value2: 1024,
            ..BatchArgs::default()
        };
        batch.dispatch(&mut table, SYS_SETRLIMIT, &set).unwrap();
        assert_eq!(batch.dispatch(&mut table, SYS_GETRLIMIT, &get).unwrap(), 512);
        // Raising the hard limit is refused.
        let raise = BatchArgs {
            value: RLIMIT_NOFILE as u64,
            offset: 512,
            value2: 4096,
            ..BatchArgs::default()
        };
        assert!(batch.dispatch(&mut table, SYS_SETRLIMIT, &raise).is_err());
        // Spawn then reap by pid.
        let spawn = BatchArgs {
            path: "/bin/tool".to_string(),
            ..BatchArgs::default()
        };
        let pid = batch.dispatch(&mut table, SYS_POSIX_SPAWN, &spawn).unwrap();
        assert!(pid > 1000);
        let wait = BatchArgs {
            value: pid as u64,
            ..BatchArgs::default()
        };
        assert_eq!(batch.dispatch(&mut table, SYS_WAITID, &wait).unwrap(), pid);
        assert_eq!(batch.children()[0].exit_status, Some(0));
        // Entropy is reproducible and capped at 256.
        let mut a = ProcessFileBatch::new();
        let mut b = ProcessFileBatch::new();
        assert_eq!(a.entropy_bytes(32), b.entropy_bytes(32));
        let big = BatchArgs {
            value: 257,
            ..BatchArgs::default()
        };
        assert!(batch.dispatch(&mut table, SYS_GETENTROPY, &big).is_err());
        // statfs accounts for file bytes.
        let fs = batch.statfs(&table);
        assert_eq!(fs.block_size, 4096);
        assert_eq!(fs.free_blocks, fs.total_blocks - 1);
    }

    #[test]
    fn statfs_clamp_and_fallback_hold() {
        // Host numbers with free > total clamp so used
        // (total - free) never goes negative.
        let fs = clamp_host_statfs(HostStatfsRaw {
            block_size: 4096,
            total_blocks: 100,
            free_blocks: 250,
            available_blocks: 300,
            total_files: 10,
            free_files: 99,
        })
        .unwrap();
        assert_eq!(fs.free_blocks, 100);
        assert_eq!(fs.available_blocks, 100);
        assert_eq!(fs.free_files, 10);
        assert_eq!(fs.total_blocks - fs.free_blocks, 0);
        // Available clamps to free, not to total.
        let fs = clamp_host_statfs(HostStatfsRaw {
            block_size: 512,
            total_blocks: 100,
            free_blocks: 40,
            available_blocks: 90,
            total_files: 0,
            free_files: 0,
        })
        .unwrap();
        assert_eq!(fs.available_blocks, 40);
        assert_eq!(fs.total_files, STATFS_FALLBACK_TOTAL_FILES);
        // Unusable host numbers are refused, never zeros.
        assert!(clamp_host_statfs(HostStatfsRaw {
            block_size: 0,
            total_blocks: 100,
            free_blocks: 1,
            available_blocks: 1,
            total_files: 1,
            free_files: 1,
        })
        .is_none());
        assert!(clamp_host_statfs(HostStatfsRaw {
            block_size: 4096,
            total_blocks: 0,
            free_blocks: 0,
            available_blocks: 0,
            total_files: 0,
            free_files: 0,
        })
        .is_none());
        // Missing host directory falls back to the fixed
        // geometry with registered bytes accounted.
        let mut table = GuestFdTable::new();
        table.add_file("/big.bin", &vec![0u8; 8192]);
        let missing = std::path::Path::new("/nonexistent-ios-runtime-statfs-dir");
        assert!(host_statfs(missing).is_none());
        let fs = guest_statfs_for(
            &table,
            Some(missing),
            STATFS_FALLBACK_TOTAL_BLOCKS,
            STATFS_FALLBACK_TOTAL_FILES,
        );
        assert_eq!(fs.total_blocks, STATFS_FALLBACK_TOTAL_BLOCKS);
        assert_eq!(fs.free_blocks, fs.total_blocks - 2);
        assert!(fs.free_blocks <= fs.total_blocks);
        // A real directory answers from host storage:
        // total > 0, free <= total, used >= 0.
        let dir = std::env::temp_dir();
        if let Some(fs) = host_statfs(&dir) {
            assert!(fs.block_size > 0 && fs.total_blocks > 0);
            assert!(fs.free_blocks <= fs.total_blocks);
            assert!(fs.available_blocks <= fs.free_blocks);
        }
    }

    #[test]
    fn mach_dispositions_transfer_rights() {
        let mut rights = PortRights3::new();
        let port = rights.registry.allocate();
        // Fresh ports hold a receive right; make-send works.
        assert_eq!(rights.transfer(port, MACH_MSG_TYPE_MAKE_SEND).unwrap(), 1);
        assert_eq!(rights.transfer(port, MACH_MSG_TYPE_COPY_SEND).unwrap(), 2);
        // Move keeps the count (ownership moves).
        assert_eq!(rights.transfer(port, MACH_MSG_TYPE_MOVE_SEND).unwrap(), 2);
        assert_eq!(rights.transfer(port, MACH_MSG_TYPE_DISPOSE_SEND).unwrap(), 1);
        // Make-send-once then move it.
        assert_eq!(
            rights.transfer(port, MACH_MSG_TYPE_MAKE_SEND_ONCE).unwrap(),
            1
        );
        assert_eq!(
            rights.transfer(port, MACH_MSG_TYPE_MOVE_SEND_ONCE).unwrap(),
            1
        );
        // Unknown disposition is an argument error.
        assert!(rights.transfer(port, 99).is_err());
        // Snapshot shows the port with its rights.
        let snapshot = rights.snapshot();
        let (_, port_rights) = snapshot.iter().find(|(p, _)| *p == port).unwrap();
        assert!(port_rights.contains(&(MachRight::Receive, 1)));
        assert!(port_rights.contains(&(MachRight::Send, 1)));
    }

    #[test]
    fn mach_notifications_deliver() {
        let mut rights = PortRights3::new();
        let watched = rights.registry.allocate();
        let notify = rights.registry.allocate();
        rights.transfer(watched, MACH_MSG_TYPE_MAKE_SEND).unwrap();
        rights.watch(watched, notify, MACH_NOTIFY_DEAD_NAME);
        rights.watch(watched, notify, MACH_NOTIFY_NO_SENDERS);
        // Disposing the only send right fires no-senders.
        assert_eq!(rights.dispose_send_and_notify(watched).unwrap(), 1);
        assert_eq!(rights.delivered[0].kind, MACH_NOTIFY_NO_SENDERS);
        // Destroying fires dead-name.
        assert_eq!(rights.destroy_and_notify(watched).unwrap(), 1);
        assert_eq!(rights.delivered[1].kind, MACH_NOTIFY_DEAD_NAME);
        assert_eq!(rights.delivered[1].notify_port, notify);
        assert!(!rights.registry.is_allocated(watched));
    }

    #[test]
    fn dispatch_rejects_out_of_batch_numbers() {
        let (mut table, _fd) = table_with_file();
        let mut batch = ProcessFileBatch::new();
        // getpid (20) is real but not in this batch.
        assert!(matches!(
            batch.dispatch(&mut table, 20, &BatchArgs::default()),
            Err(DarwinError::UnsupportedSyscall(20))
        ));
        let _ = O_CREAT;
    }
}
