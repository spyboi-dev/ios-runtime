//! Guest file descriptor table: `open`/`read`/`write`/`close` and
//! friends over an in-memory file store the host populates.
//!
//! Milestone 46. There is no host filesystem access here: a guest
//! file is bytes the host registered with `add_file`, plus the
//! built-in `/dev/null`. That keeps the guest from reaching host
//! files it was not handed. `dup` shares one file description
//! (offset included), the way the real call does; `pipe` hands
//! out a read end and a write end over one shared in-memory
//! buffer. Reads from an empty pipe return 0 rather than
//! blocking: there is no blocking in this model. A
//! nonblocking pipe read is the one exception: it fails
//! EAGAIN while a writer remains, and returns 0 (EOF) once
//! the last write end closes.
//!
//! Flag and seek constants are the Darwin values from
//! `sys/fcntl.h` and `sys/unistd.h`.

use super::DarwinError;
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

/// Darwin `open` flags (`sys/fcntl.h`).
pub const O_RDONLY: i32 = 0x0000;
pub const O_WRONLY: i32 = 0x0001;
pub const O_RDWR: i32 = 0x0002;
pub const O_ACCMODE: i32 = 0x0003;
pub const O_NONBLOCK: i32 = 0x0004;
pub const O_APPEND: i32 = 0x0008;
pub const O_CREAT: i32 = 0x0200;
pub const O_TRUNC: i32 = 0x0400;
pub const O_EXCL: i32 = 0x0800;
/// Close-on-exec at `open`/`pipe2`/`dup3` time: the new
/// descriptor carries `FD_CLOEXEC` from birth, with no window
/// where a concurrent exec could inherit it.
pub const O_CLOEXEC: i32 = 0x0100_0000;
/// Close-on-fork, the `FD_CLOFORK` counterpart of `O_CLOEXEC`.
pub const O_CLOFORK: i32 = 0x0800_0000;

/// `fcntl` descriptor flags (`sys/fcntl.h`), the values
/// `F_GETFD` returns and `F_SETFD` takes.
pub const FD_CLOEXEC: i32 = 1;
pub const FD_CLOFORK: i32 = 2;

/// `fcntl` commands this table implements (`sys/fcntl.h`).
pub const F_GETFD: i32 = 1;
pub const F_SETFD: i32 = 2;
pub const F_GETFL: i32 = 3;
pub const F_SETFL: i32 = 4;

/// Highest guest descriptor number `dup3` accepts. The table
/// itself allocates without a hard cap, but a `dup3` target at
/// or past the descriptor-set size the layer's `select`
/// handles (1024) is out of range, as a target past
/// `getdtablesize` is on Darwin.
pub const MAX_GUEST_FD: i32 = 1024;

/// Darwin errnos the descriptor calls below report.
pub const EBADF: i32 = 9;
pub const EAGAIN: i32 = 35;
pub const EINVAL: i32 = 22;
pub const EPIPE: i32 = 32;

fn errno(call: &'static str, errno: i32) -> DarwinError {
    DarwinError::SystemCall { call, errno }
}

/// `lseek` whence values.
pub const SEEK_SET: i32 = 0;
pub const SEEK_CUR: i32 = 1;
pub const SEEK_END: i32 = 2;

/// `openat`/`fstatat` dirfd for "relative to the current
/// directory" (`fcntl.h`). The store has no working directory,
/// so a relative path is looked up as given.
pub const AT_FDCWD: i32 = -100;

/// `fstatat` flag: do not follow a final symlink (`fcntl.h`).
/// The store has no symlinks, so the flag changes nothing, but
/// it is accepted.
pub const AT_SYMLINK_NOFOLLOW: i32 = 0x2000;

/// `getdirentries64` entry types (`sys/dirent.h`).
pub const DT_DIR: u8 = 4;
pub const DT_REG: u8 = 8;

/// One entry in a registered directory.
#[derive(Debug, Clone)]
pub struct DirEntry {
    pub name: String,
    pub is_dir: bool,
}

/// A registered directory's entries and the read position
/// `getdirentries64` has reached.
#[derive(Debug)]
pub struct DirState {
    pub path: String,
    pub entries: Vec<DirEntry>,
    pub offset: usize,
}

/// A guest file's settable attributes: the state
/// `setattrlist` reads and writes. `mode` holds only the
/// permission and set-id bits (`0o7777`); the file-type bits
/// come from the target kind. Times are `(seconds,
/// nanoseconds)` with nanoseconds normalized to
/// `0..1_000_000_000`. The default owner is the guest user
/// (`mobile`, uid 501, gid 20), matching the libSystem
/// bridge's password entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileAttrs {
    pub uid: u32,
    pub gid: u32,
    pub mode: u32,
    pub flags: u32,
    pub atime: (i64, i64),
    pub mtime: (i64, i64),
    pub ctime: (i64, i64),
}

impl FileAttrs {
    /// Defaults for a registered regular file.
    pub fn file_default() -> Self {
        Self {
            uid: 501,
            gid: 20,
            mode: 0o644,
            flags: 0,
            atime: (0, 0),
            mtime: (0, 0),
            ctime: (0, 0),
        }
    }

    /// Defaults for a registered directory.
    pub fn dir_default() -> Self {
        Self {
            mode: 0o755,
            ..Self::file_default()
        }
    }

    /// Defaults for `/dev/null`: root-owned, world-writable,
    /// as on a real system.
    pub fn null_default() -> Self {
        Self {
            uid: 0,
            gid: 0,
            mode: 0o666,
            ..Self::file_default()
        }
    }
}

/// A regular guest file's contents and read/write offset.
#[derive(Debug)]
pub struct FileState {
    pub data: Vec<u8>,
    pub offset: u64,
    pub attrs: FileAttrs,
}

/// One pipe: the byte queue plus how many descriptors hold
/// each end. The counts are what make EOF and EPIPE real: a
/// read end sees EOF only once the last write end closes, and
/// a write end gets EPIPE once the last read end closes. A
/// `dup` alias counts as another holder of its end.
#[derive(Debug)]
pub struct PipeState {
    buf: VecDeque<u8>,
    readers: usize,
    writers: usize,
}

/// What a guest file descriptor points at. A regular file is
/// shared by reference, so `dup` aliases share one offset.
#[derive(Debug, Clone)]
pub enum FdTarget {
    File(Rc<RefCell<FileState>>),
    PipeRead(Rc<RefCell<PipeState>>),
    PipeWrite(Rc<RefCell<PipeState>>),
    /// `/dev/null`: reads give EOF, writes are discarded.
    Null,
    /// A registered directory: readable only through
    /// `getdirentries64`.
    Dir(Rc<RefCell<DirState>>),
}

#[derive(Debug)]
struct FdEntry {
    target: FdTarget,
    append: bool,
    /// `FD_CLOEXEC`: close this descriptor on exec. Per
    /// descriptor, as on Darwin: `dup`/`dup2` clear it on the
    /// new descriptor, `dup3` sets it only from its flags.
    cloexec: bool,
    /// `FD_CLOFORK`: close this descriptor in a fork child.
    /// Recorded and reported through `fcntl`; the table has
    /// no fork of its own, so nothing here acts on it yet.
    clofork: bool,
    /// `O_NONBLOCK` status: an empty pipe read fails with
    /// EAGAIN instead of returning 0. Kept per descriptor and
    /// copied by `dup`, the way `append` already was; a
    /// `F_SETFL` after a `dup` therefore moves only the
    /// descriptor it names, where Darwin would move the
    /// shared description.
    nonblock: bool,
    /// Access mode (`O_RDONLY`/`O_WRONLY`/`O_RDWR`) the
    /// descriptor was created with, for `F_GETFL`.
    accmode: i32,
}

impl FdEntry {
    fn new(target: FdTarget) -> Self {
        Self {
            target,
            append: false,
            cloexec: false,
            clofork: false,
            nonblock: false,
            accmode: O_RDONLY,
        }
    }

    /// The entry an `open` with `flags` produces.
    fn from_open(target: FdTarget, flags: i32) -> Self {
        Self {
            target,
            append: flags & O_APPEND != 0,
            cloexec: flags & O_CLOEXEC != 0,
            clofork: flags & O_CLOFORK != 0,
            nonblock: flags & O_NONBLOCK != 0,
            accmode: flags & O_ACCMODE,
        }
    }
}

/// Count one more holder of a pipe end. Other targets hold no
/// per-holder state to count.
fn retain_target(target: &FdTarget) {
    match target {
        FdTarget::PipeRead(pipe) => pipe.borrow_mut().readers += 1,
        FdTarget::PipeWrite(pipe) => pipe.borrow_mut().writers += 1,
        _ => {}
    }
}

/// Drop one holder of a pipe end: a close, or the descriptor
/// a `dup2`/`dup3` replaced.
fn release_target(target: &FdTarget) {
    match target {
        FdTarget::PipeRead(pipe) => {
            let mut state = pipe.borrow_mut();
            state.readers = state.readers.saturating_sub(1);
        }
        FdTarget::PipeWrite(pipe) => {
            let mut state = pipe.borrow_mut();
            state.writers = state.writers.saturating_sub(1);
        }
        _ => {}
    }
}

/// A guest file's `stat` result: size and mode only. The mode
/// for a regular file is `0o100644`; for `/dev/null` it is the
/// character-device mode `0o020666`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GuestStat {
    pub size: u64,
    pub mode: u32,
}

pub const REGULAR_FILE_MODE: u32 = 0o100644;
pub const NULL_DEVICE_MODE: u32 = 0o020666;

/// The guest file descriptor table. Descriptors 0, 1, and 2 are
/// stdin, stdout, and stderr and are not held here: 0 reads as
/// EOF and 1/2 are the captured output in `DarwinLayer`.
/// The first descriptor `open` hands out is 3.
#[derive(Debug)]
pub struct GuestFdTable {
    next_fd: i32,
    fds: HashMap<i32, FdEntry>,
    files: HashMap<String, Rc<RefCell<FileState>>>,
    dirs: HashMap<String, Vec<DirEntry>>,
    dir_attrs: HashMap<String, FileAttrs>,
    null_attrs: FileAttrs,
}

/// A file resolved and held for one attribute operation:
/// the target `setattrlist` authorizes against and then
/// mutates. Holding the shared file state (not the path)
/// means a later re-registration of the path cannot
/// redirect the change to a different file, the same rule
/// XNU gets by opening the path `O_PATH` first.
#[derive(Debug, Clone)]
pub enum HeldTarget {
    File(Rc<RefCell<FileState>>),
    Dir(String),
    Null,
}

impl GuestFdTable {
    pub fn new() -> Self {
        Self {
            next_fd: 3,
            fds: HashMap::new(),
            files: HashMap::new(),
            dirs: HashMap::new(),
            dir_attrs: HashMap::new(),
            null_attrs: FileAttrs::null_default(),
        }
    }

    /// Register a directory the guest can open by path. The
    /// entries are the names listed by `getdirentries64`; a
    /// name ending in `/` is a subdirectory entry.
    pub fn add_dir(&mut self, path: &str, entries: &[&str]) {
        self.dir_attrs
            .entry(path.to_string())
            .or_insert_with(FileAttrs::dir_default);
        self.dirs.insert(
            path.to_string(),
            entries
                .iter()
                .map(|e| DirEntry {
                    is_dir: e.ends_with('/'),
                    name: e.trim_end_matches('/').to_string(),
                })
                .collect(),
        );
    }

    /// Paths of the registered directories, sorted.
    pub fn dir_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.dirs.keys().cloned().collect();
        names.sort();
        names
    }

    /// Register a file the guest can open by path. Overwrites
    /// any file already registered under the same path.
    pub fn add_file(&mut self, path: &str, bytes: &[u8]) {
        self.files.insert(
            path.to_string(),
            Rc::new(RefCell::new(FileState {
                data: bytes.to_vec(),
                offset: 0,
                attrs: FileAttrs::file_default(),
            })),
        );
    }

    /// A copy of a registered file's bytes, or None.
    pub fn file_bytes(&self, path: &str) -> Option<Vec<u8>> {
        self.files.get(path).map(|f| f.borrow().data.clone())
    }

    /// Paths of the registered files, sorted.
    pub fn file_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.files.keys().cloned().collect();
        names.sort();
        names
    }

    /// How many descriptors are open.
    pub fn open_count(&self) -> usize {
        self.fds.len()
    }

    /// `poll`/`select`/`kevent` readiness: a regular file is
    /// always readable, a pipe read end only while it holds
    /// bytes, `/dev/null` reads as EOF (readable), a directory
    /// never is. An unknown fd is not readable.
    pub fn is_readable(&self, fd: i32) -> bool {
        match self.fds.get(&fd).map(|e| &e.target) {
            Some(FdTarget::File(_)) => true,
            Some(FdTarget::PipeRead(pipe)) => !pipe.borrow().buf.is_empty(),
            Some(FdTarget::PipeWrite(_)) => false,
            Some(FdTarget::Null) => true,
            Some(FdTarget::Dir(_)) => false,
            None => false,
        }
    }

    /// Writability for the same calls: regular files and pipe
    /// write ends accept writes, `/dev/null` discards them, a
    /// pipe read end and a directory do not.
    pub fn is_writable(&self, fd: i32) -> bool {
        match self.fds.get(&fd).map(|e| &e.target) {
            Some(FdTarget::File(_)) => true,
            Some(FdTarget::PipeRead(_)) => false,
            Some(FdTarget::PipeWrite(_)) => true,
            Some(FdTarget::Null) => true,
            Some(FdTarget::Dir(_)) => false,
            None => false,
        }
    }

    pub fn is_open(&self, fd: i32) -> bool {
        self.fds.contains_key(&fd)
    }

    fn alloc_fd(&mut self, entry: FdEntry) -> i32 {
        // Skip numbers a `dup2`/`dup3` already claimed ahead
        // of the counter, so an allocation can never overwrite
        // a live descriptor.
        while self.fds.contains_key(&self.next_fd) {
            self.next_fd += 1;
        }
        let fd = self.next_fd;
        self.next_fd += 1;
        self.fds.insert(fd, entry);
        fd
    }

    fn entry(&self, fd: i32) -> Result<&FdEntry, DarwinError> {
        self.fds.get(&fd).ok_or(DarwinError::InvalidArgument {
            call: "unknown guest fd",
            value: fd as u64,
        })
    }

    /// `open(path, flags)`: look the path up in the registered
    /// files. `/dev/null` is built in. `O_CREAT` creates an empty
    /// file; `O_TRUNC` empties an existing one. Anything else
    /// missing is an error (ENOENT is 2).
    pub fn open(&mut self, path: &str, flags: i32) -> Result<i32, DarwinError> {
        if path == "/dev/null" {
            return Ok(self.alloc_fd(FdEntry::from_open(FdTarget::Null, flags)));
        }
        if let Some(entries) = self.dirs.get(path) {
            return Ok(self.alloc_fd(FdEntry::from_open(
                FdTarget::Dir(Rc::new(RefCell::new(DirState {
                    path: path.to_string(),
                    entries: entries.clone(),
                    offset: 0,
                }))),
                flags,
            )));
        }
        if let Some(file) = self.files.get(path) {
            if flags & O_EXCL != 0 && flags & O_CREAT != 0 {
                return Err(DarwinError::InvalidArgument {
                    call: "open O_EXCL on an existing file",
                    value: 17, // EEXIST
                });
            }
            if flags & O_TRUNC != 0 {
                let mut state = file.borrow_mut();
                state.data.clear();
                state.offset = 0;
            }
            return Ok(self.alloc_fd(FdEntry::from_open(
                FdTarget::File(Rc::clone(file)),
                flags,
            )));
        }
        if flags & O_CREAT != 0 {
            let file = Rc::new(RefCell::new(FileState {
                data: Vec::new(),
                offset: 0,
                attrs: FileAttrs::file_default(),
            }));
            self.files.insert(path.to_string(), Rc::clone(&file));
            return Ok(self.alloc_fd(FdEntry::from_open(
                FdTarget::File(file),
                flags,
            )));
        }
        Err(DarwinError::InvalidArgument {
            call: "open unknown path",
            value: 2, // ENOENT
        })
    }

    /// Resolve `path` against `dirfd` for `openat`/`fstatat`:
    /// an absolute path is used as given, `AT_FDCWD` looks the
    /// relative path up as given, and any other dirfd must be an
    /// open directory whose path the relative path joins.
    fn resolve_at(&self, dirfd: i32, path: &str) -> Result<String, DarwinError> {
        if path.starts_with('/') || dirfd == AT_FDCWD {
            return Ok(path.to_string());
        }
        let entry = self.entry(dirfd)?;
        match &entry.target {
            FdTarget::Dir(dir) => {
                let base = dir.borrow().path.clone();
                Ok(format!("{base}/{path}"))
            }
            _ => Err(DarwinError::InvalidArgument {
                call: "openat/fstatat on a non-directory dirfd",
                value: dirfd as u64,
            }),
        }
    }

    /// `openat(dirfd, path, flags)`: like `open`, with the path
    /// resolved against `dirfd`.
    pub fn open_at(
        &mut self,
        dirfd: i32,
        path: &str,
        flags: i32,
    ) -> Result<i32, DarwinError> {
        let resolved = self.resolve_at(dirfd, path)?;
        self.open(&resolved, flags)
    }

    /// `fstatat(dirfd, path)`: like `stat`, with the path
    /// resolved against `dirfd`.
    pub fn stat_at(
        &self,
        dirfd: i32,
        path: &str,
    ) -> Result<GuestStat, DarwinError> {
        let resolved = self.resolve_at(dirfd, path)?;
        self.stat(&resolved)
    }

    fn sys_errno(call: &'static str, errno: i32) -> DarwinError {
        DarwinError::SystemCall { call, errno }
    }

    /// Hold the file at `path` for an attribute operation.
    /// A trailing slash names a directory: the trimmed path
    /// must be a directory, else `ENOTDIR`. The store has
    /// no symlinks, so `FSOPT_NOFOLLOW` changes nothing.
    /// Missing paths are `ENOENT`.
    pub fn hold_path(&self, path: &str) -> Result<HeldTarget, DarwinError> {
        let dir_only = path.len() > 1 && path.ends_with('/');
        let trimmed = if dir_only {
            path.trim_end_matches('/')
        } else {
            path
        };
        if trimmed == "/dev/null" {
            if dir_only {
                return Err(Self::sys_errno("setattrlist", 20)); // ENOTDIR
            }
            return Ok(HeldTarget::Null);
        }
        if self.dirs.contains_key(trimmed) {
            return Ok(HeldTarget::Dir(trimmed.to_string()));
        }
        if let Some(file) = self.files.get(trimmed) {
            if dir_only {
                return Err(Self::sys_errno("setattrlist", 20)); // ENOTDIR
            }
            return Ok(HeldTarget::File(Rc::clone(file)));
        }
        Err(Self::sys_errno("setattrlist", 2)) // ENOENT
    }

    /// Hold the file at `dirfd`/`path` for an attribute
    /// operation. An absolute path ignores `dirfd`;
    /// `AT_FDCWD` looks the relative path up as given; any
    /// other `dirfd` must be an open directory (`EBADF`
    /// when unknown, `ENOTDIR` when not a directory), and
    /// `.`/`..` components resolve lexically against it.
    pub fn hold_at(
        &self,
        dirfd: i32,
        path: &str,
    ) -> Result<HeldTarget, DarwinError> {
        if path.starts_with('/') || dirfd == AT_FDCWD {
            return self.hold_path(path);
        }
        let entry = self
            .fds
            .get(&dirfd)
            .ok_or_else(|| Self::sys_errno("setattrlistat", 9))?; // EBADF
        let base = match &entry.target {
            FdTarget::Dir(dir) => dir.borrow().path.clone(),
            _ => return Err(Self::sys_errno("setattrlistat", 20)), // ENOTDIR
        };
        let mut parts: Vec<&str> = base.split('/').filter(|p| !p.is_empty()).collect();
        let dir_only = path.len() > 1 && path.ends_with('/');
        for part in path.split('/') {
            match part {
                "" | "." => {}
                ".." => {
                    parts.pop();
                }
                p => parts.push(p),
            }
        }
        let mut resolved = format!("/{}", parts.join("/"));
        if dir_only {
            resolved.push('/');
        }
        self.hold_path(&resolved)
    }

    /// Hold the file behind `fd` for an attribute
    /// operation: an unknown descriptor is `EBADF`, a pipe
    /// (not a vnode) is `EINVAL`.
    pub fn hold_fd(&self, fd: i32) -> Result<HeldTarget, DarwinError> {
        let entry = self
            .fds
            .get(&fd)
            .ok_or_else(|| Self::sys_errno("fsetattrlist", 9))?; // EBADF
        match &entry.target {
            FdTarget::File(file) => Ok(HeldTarget::File(Rc::clone(file))),
            FdTarget::Dir(dir) => Ok(HeldTarget::Dir(dir.borrow().path.clone())),
            FdTarget::Null => Ok(HeldTarget::Null),
            FdTarget::PipeRead(_) | FdTarget::PipeWrite(_) => {
                Err(Self::sys_errno("fsetattrlist", 22)) // EINVAL
            }
        }
    }

    /// The current attributes of a held target.
    pub fn attrs_of(&self, target: &HeldTarget) -> FileAttrs {
        match target {
            HeldTarget::File(file) => file.borrow().attrs,
            HeldTarget::Dir(path) => self
                .dir_attrs
                .get(path)
                .copied()
                .unwrap_or_else(FileAttrs::dir_default),
            HeldTarget::Null => self.null_attrs,
        }
    }

    /// Replace a held target's attributes in one write, so
    /// a planned change lands whole or not at all.
    pub fn apply_attrs(&mut self, target: &HeldTarget, attrs: FileAttrs) {
        match target {
            HeldTarget::File(file) => file.borrow_mut().attrs = attrs,
            HeldTarget::Dir(path) => {
                self.dir_attrs.insert(path.clone(), attrs);
            }
            HeldTarget::Null => self.null_attrs = attrs,
        }
    }

    /// Attributes of the file or directory at `path`, or
    /// None when the path is not registered.
    pub fn attrs_at_path(&self, path: &str) -> Option<FileAttrs> {
        if path == "/dev/null" {
            return Some(self.null_attrs);
        }
        if let Some(file) = self.files.get(path) {
            return Some(file.borrow().attrs);
        }
        self.dir_attrs.get(path).copied()
    }

    /// Attributes of the file behind `fd`, or None for
    /// pipes and unknown descriptors.
    pub fn attrs_of_fd(&self, fd: i32) -> Option<FileAttrs> {
        match self.fds.get(&fd).map(|e| &e.target) {
            Some(FdTarget::File(file)) => Some(file.borrow().attrs),
            Some(FdTarget::Dir(dir)) => self
                .dir_attrs
                .get(&dir.borrow().path)
                .copied()
                .or_else(|| Some(FileAttrs::dir_default())),
            Some(FdTarget::Null) => Some(self.null_attrs),
            _ => None,
        }
    }

    /// Attributes at `dirfd`/`path`, resolved like
    /// `stat_at`. None when unregistered or unresolvable.
    pub fn attrs_at(&self, dirfd: i32, path: &str) -> Option<FileAttrs> {
        let resolved = self.resolve_at(dirfd, path).ok()?;
        self.attrs_at_path(&resolved)
    }

    /// Set the attributes stored for `path` directly.
    /// Host-side setup for tests and fixtures; returns
    /// false when the path is not registered.
    pub fn set_attrs_at_path(&mut self, path: &str, attrs: FileAttrs) -> bool {
        if path == "/dev/null" {
            self.null_attrs = attrs;
            return true;
        }
        if let Some(file) = self.files.get(path) {
            file.borrow_mut().attrs = attrs;
            return true;
        }
        if self.dirs.contains_key(path) {
            self.dir_attrs.insert(path.to_string(), attrs);
            return true;
        }
        false
    }

    /// `read(fd, len)`: up to `len` bytes from the descriptor's
    /// current offset. A regular file returns 0 at EOF; a pipe
    /// read end drains what is buffered and returns 0 when empty.
    pub fn read(&mut self, fd: i32, len: usize) -> Result<Vec<u8>, DarwinError> {
        if fd == 0 {
            return Ok(Vec::new());
        }
        let entry = self.entry(fd)?;
        match &entry.target {
            FdTarget::File(file) => {
                let mut state = file.borrow_mut();
                let available =
                    state.data.len().saturating_sub(state.offset as usize);
                let n = len.min(available);
                let out = state.data[state.offset as usize..state.offset as usize + n]
                    .to_vec();
                state.offset += n as u64;
                Ok(out)
            }
            FdTarget::PipeRead(pipe) => {
                let mut state = pipe.borrow_mut();
                if state.buf.is_empty() && len > 0 {
                    // EOF once the last write end is gone,
                    // whatever the blocking mode. With a
                    // writer still open, a nonblocking read
                    // fails EAGAIN; a blocking one keeps this
                    // model's no-wait rule and returns 0.
                    if state.writers == 0 {
                        return Ok(Vec::new());
                    }
                    if entry.nonblock {
                        return Err(errno("read", EAGAIN));
                    }
                    return Ok(Vec::new());
                }
                let n = len.min(state.buf.len());
                Ok(state.buf.drain(..n).collect())
            }
            FdTarget::PipeWrite(_) => Err(DarwinError::InvalidArgument {
                call: "read from a pipe write end",
                value: fd as u64,
            }),
            FdTarget::Null => Ok(Vec::new()),
            FdTarget::Dir(_) => Err(DarwinError::InvalidArgument {
                call: "read from a directory fd",
                value: fd as u64,
            }),
        }
    }

    /// `readv(fd, lens)`: one `read` per iovec, in order. The
    /// total is the sum of the bytes read; a short read on one
    /// iovec stops the vector, as the real call does.
    pub fn readv(
        &mut self,
        fd: i32,
        lens: &[usize],
    ) -> Result<Vec<Vec<u8>>, DarwinError> {
        let mut out = Vec::with_capacity(lens.len());
        for &len in lens {
            let chunk = self.read(fd, len)?;
            let short = chunk.len() < len;
            out.push(chunk);
            if short {
                break;
            }
        }
        Ok(out)
    }

    /// `writev(fd, chunks)`: one `write` per iovec, in order.
    pub fn writev(
        &mut self,
        fd: i32,
        chunks: &[&[u8]],
    ) -> Result<usize, DarwinError> {
        let mut total = 0;
        for chunk in chunks {
            total += self.write(fd, chunk)?;
        }
        Ok(total)
    }

    /// `getdirentries64(fd, bufsize)`: pack Darwin `dirent`
    /// records for a directory fd into `bufsize` bytes and return
    /// them with the new read position. A record is `d_ino`
    /// (u64), `d_seekoff` (u64), `d_reclen` (u16), `d_namlen`
    /// (u16), `d_type` (u8), then the NUL-terminated name,
    /// padded to an 8-byte boundary. `d_seekoff` is the index of
    /// the next entry. A record that does not fit whole is left
    /// for the next call; the position counts entries read.
    pub fn getdirentries64(
        &mut self,
        fd: i32,
        bufsize: usize,
    ) -> Result<(Vec<u8>, u64), DarwinError> {
        let entry = self.entry(fd)?;
        let dir = match &entry.target {
            FdTarget::Dir(dir) => Rc::clone(dir),
            _ => {
                return Err(DarwinError::InvalidArgument {
                    call: "getdirentries64 on a non-directory fd",
                    value: fd as u64,
                })
            }
        };
        let mut state = dir.borrow_mut();
        let mut out = Vec::new();
        while state.offset < state.entries.len() {
            let name = state.entries[state.offset].name.clone();
            let is_dir = state.entries[state.offset].is_dir;
            let namlen = name.len();
            let reclen = (21 + namlen + 1 + 7) & !7;
            if out.len() + reclen > bufsize {
                break;
            }
            let mut ino: u64 = 0xcbf2_9ce4_8422_2325;
            for b in format!("{}/{}", state.path, name).as_bytes() {
                ino ^= *b as u64;
                ino = ino.wrapping_mul(0x0000_0100_0000_01b3);
            }
            let mut record = Vec::with_capacity(reclen);
            record.extend_from_slice(&ino.to_le_bytes());
            record.extend_from_slice(&((state.offset + 1) as u64).to_le_bytes());
            record.extend_from_slice(&(reclen as u16).to_le_bytes());
            record.extend_from_slice(&(namlen as u16).to_le_bytes());
            record.push(if is_dir { DT_DIR } else { DT_REG });
            record.extend_from_slice(name.as_bytes());
            record.push(0);
            record.resize(reclen, 0);
            out.extend_from_slice(&record);
            state.offset += 1;
        }
        Ok((out, state.offset as u64))
    }

    /// `write(fd, bytes)`: writes at the descriptor's offset (at
    /// the end when opened with `O_APPEND`) and extends the file
    /// as needed. Returns the number of bytes written.
    pub fn write(&mut self, fd: i32, bytes: &[u8]) -> Result<usize, DarwinError> {
        let entry = self.entry(fd)?;
        match &entry.target {
            FdTarget::File(file) => {
                let mut state = file.borrow_mut();
                if entry.append {
                    state.offset = state.data.len() as u64;
                }
                let off = state.offset as usize;
                if off + bytes.len() > state.data.len() {
                    state.data.resize(off + bytes.len(), 0);
                }
                state.data[off..off + bytes.len()].copy_from_slice(bytes);
                state.offset += bytes.len() as u64;
                Ok(bytes.len())
            }
            FdTarget::PipeWrite(pipe) => {
                let mut state = pipe.borrow_mut();
                if state.readers == 0 && !bytes.is_empty() {
                    // No read end remains: EPIPE, as a write
                    // to a readerless pipe fails on Darwin
                    // (the SIGPIPE half is the signal layer's).
                    return Err(errno("write", EPIPE));
                }
                state.buf.extend(bytes.iter().copied());
                Ok(bytes.len())
            }
            FdTarget::PipeRead(_) => Err(DarwinError::InvalidArgument {
                call: "write to a pipe read end",
                value: fd as u64,
            }),
            FdTarget::Null => Ok(bytes.len()),
            FdTarget::Dir(_) => Err(DarwinError::InvalidArgument {
                call: "write to a directory fd",
                value: fd as u64,
            }),
        }
    }

    /// `close(fd)`: drops the descriptor, releasing its hold
    /// on a pipe end. Closing an unknown descriptor is an
    /// error.
    pub fn close(&mut self, fd: i32) -> Result<(), DarwinError> {
        match self.fds.remove(&fd) {
            Some(entry) => {
                release_target(&entry.target);
                Ok(())
            }
            None => Err(DarwinError::InvalidArgument {
                call: "close unknown guest fd",
                value: fd as u64,
            }),
        }
    }

    /// `lseek(fd, offset, whence)`: moves a regular file's
    /// offset and returns the new one. Pipes and `/dev/null`
    /// cannot seek.
    pub fn lseek(
        &mut self,
        fd: i32,
        offset: i64,
        whence: i32,
    ) -> Result<u64, DarwinError> {
        let entry = self.entry(fd)?;
        let file = match &entry.target {
            FdTarget::File(file) => file,
            _ => {
                return Err(DarwinError::InvalidArgument {
                    call: "lseek on a non-seekable fd",
                    value: fd as u64,
                })
            }
        };
        let mut state = file.borrow_mut();
        let base: i64 = match whence {
            SEEK_SET => 0,
            SEEK_CUR => state.offset as i64,
            SEEK_END => state.data.len() as i64,
            _ => {
                return Err(DarwinError::InvalidArgument {
                    call: "lseek unknown whence",
                    value: whence as u64,
                })
            }
        };
        let new = base
            .checked_add(offset)
            .filter(|v| *v >= 0)
            .ok_or(DarwinError::InvalidArgument {
                call: "lseek before the start of the file",
                value: offset as u64,
            })?;
        state.offset = new as u64;
        Ok(new as u64)
    }

    /// `ftruncate(fd, len)`: resize a regular file, zero-filling
    /// the extension. The offset is clamped into the new size.
    pub fn ftruncate(&mut self, fd: i32, len: u64) -> Result<(), DarwinError> {
        let entry = self.entry(fd)?;
        let file = match &entry.target {
            FdTarget::File(file) => file,
            _ => {
                return Err(DarwinError::InvalidArgument {
                    call: "ftruncate on a non-regular fd",
                    value: fd as u64,
                })
            }
        };
        let mut state = file.borrow_mut();
        state.data.resize(len as usize, 0);
        if state.offset > len {
            state.offset = len;
        }
        Ok(())
    }

    /// `truncate(path, len)`: resize a registered file by path.
    pub fn truncate(&mut self, path: &str, len: u64) -> Result<(), DarwinError> {
        let file = self.files.get(path).ok_or(DarwinError::InvalidArgument {
            call: "truncate unknown path",
            value: 2, // ENOENT
        })?;
        let mut state = file.borrow_mut();
        state.data.resize(len as usize, 0);
        if state.offset > len {
            state.offset = len;
        }
        Ok(())
    }

    /// `fsync(fd)`: the store is in memory, so there is nothing
    /// to flush; the call only checks the descriptor exists.
    pub fn fsync(&self, fd: i32) -> Result<(), DarwinError> {
        self.entry(fd)?;
        Ok(())
    }

    /// The alias entry a `dup`/`dup2` installs: same target
    /// and status flags as the source, descriptor flags
    /// cleared, as Darwin clears `FD_CLOEXEC` on the new
    /// descriptor. The caller retains the target for the new
    /// holder.
    fn alias_entry(source: &FdEntry) -> FdEntry {
        FdEntry {
            target: source.target.clone(),
            append: source.append,
            cloexec: false,
            clofork: false,
            nonblock: source.nonblock,
            accmode: source.accmode,
        }
    }

    /// `dup(fd)`: a new descriptor sharing the same file
    /// description, offset included.
    pub fn dup(&mut self, fd: i32) -> Result<i32, DarwinError> {
        let cloned = Self::alias_entry(self.entry(fd)?);
        retain_target(&cloned.target);
        Ok(self.alloc_fd(cloned))
    }

    /// `dup2(from, to)`: `to` becomes an alias of `from`,
    /// closing whatever `to` held first. `from == to` is a no-op
    /// that still checks `from` exists.
    pub fn dup2(&mut self, from: i32, to: i32) -> Result<i32, DarwinError> {
        if from == to {
            self.entry(from)?;
            return Ok(to);
        }
        let cloned = Self::alias_entry(self.entry(from)?);
        retain_target(&cloned.target);
        if let Some(replaced) = self.fds.remove(&to) {
            release_target(&replaced.target);
        }
        self.fds.insert(to, cloned);
        Ok(to)
    }

    /// `dup3(from, to, flags)` (Darwin 27): `dup2` with
    /// descriptor flags. Only `O_CLOEXEC` and `O_CLOFORK` are
    /// accepted, `from == to` is EINVAL where `dup2` treats
    /// it as a no-op, an unopened `from` or an out-of-range
    /// `to` is EBADF, and an open `to` is closed first, so
    /// its hold on a pipe end drops before the alias lands.
    /// The new descriptor's close-on-exec/close-on-fork state
    /// comes from `flags` alone; the status flags (nonblock,
    /// append, access mode) carry over from `from`.
    pub fn dup3(
        &mut self,
        from: i32,
        to: i32,
        flags: i32,
    ) -> Result<i32, DarwinError> {
        if flags & !(O_CLOEXEC | O_CLOFORK) != 0 {
            return Err(errno("dup3", EINVAL));
        }
        if from == to {
            return Err(errno("dup3", EINVAL));
        }
        if !self.fds.contains_key(&from) {
            return Err(errno("dup3", EBADF));
        }
        if !(0..MAX_GUEST_FD).contains(&to) {
            return Err(errno("dup3", EBADF));
        }
        let mut cloned = Self::alias_entry(self.entry(from)?);
        cloned.cloexec = flags & O_CLOEXEC != 0;
        cloned.clofork = flags & O_CLOFORK != 0;
        retain_target(&cloned.target);
        if let Some(replaced) = self.fds.remove(&to) {
            release_target(&replaced.target);
        }
        self.fds.insert(to, cloned);
        Ok(to)
    }

    /// `pipe()`: a read end and a write end over one shared
    /// buffer, in that order.
    pub fn pipe(&mut self) -> (i32, i32) {
        // Flags 0 always validate, so the fallible form
        // cannot fail here.
        self.pipe2(0).expect("pipe2(0) validates")
    }

    /// `pipe2(flags)` (Darwin 27): `pipe` with the ends born
    /// carrying `flags`. Only `O_NONBLOCK`, `O_CLOEXEC`, and
    /// `O_CLOFORK` are accepted; any other bit is EINVAL and
    /// no descriptor is allocated. Both ends are created with
    /// the flags already applied, so no fork or exec can
    /// observe a plain pipe in between.
    pub fn pipe2(&mut self, flags: i32) -> Result<(i32, i32), DarwinError> {
        if flags & !(O_NONBLOCK | O_CLOEXEC | O_CLOFORK) != 0 {
            return Err(errno("pipe2", EINVAL));
        }
        let pipe: Rc<RefCell<PipeState>> = Rc::new(RefCell::new(PipeState {
            buf: VecDeque::new(),
            readers: 1,
            writers: 1,
        }));
        let mut read_entry = FdEntry::new(FdTarget::PipeRead(Rc::clone(&pipe)));
        read_entry.nonblock = flags & O_NONBLOCK != 0;
        read_entry.cloexec = flags & O_CLOEXEC != 0;
        read_entry.clofork = flags & O_CLOFORK != 0;
        read_entry.accmode = O_RDONLY;
        let mut write_entry = FdEntry::new(FdTarget::PipeWrite(pipe));
        write_entry.nonblock = flags & O_NONBLOCK != 0;
        write_entry.cloexec = flags & O_CLOEXEC != 0;
        write_entry.clofork = flags & O_CLOFORK != 0;
        write_entry.accmode = O_WRONLY;
        let read = self.alloc_fd(read_entry);
        let write = self.alloc_fd(write_entry);
        Ok((read, write))
    }

    /// `fcntl(fd, cmd, arg)`: the descriptor-flag and
    /// status-flag commands. `F_GETFD` reports `FD_CLOEXEC` /
    /// `FD_CLOFORK`, `F_SETFD` sets them, `F_GETFL` reports
    /// the access mode plus `O_NONBLOCK`/`O_APPEND`, and
    /// `F_SETFL` moves those two status bits. An unopened
    /// descriptor is EBADF; any other command is EINVAL, the
    /// same refusal Darwin gives a command it does not know.
    pub fn fcntl(&mut self, fd: i32, cmd: i32, arg: i32) -> Result<i32, DarwinError> {
        if !self.fds.contains_key(&fd) {
            return Err(errno("fcntl", EBADF));
        }
        let entry = self.fds.get_mut(&fd).expect("checked above");
        match cmd {
            F_GETFD => Ok((if entry.cloexec { FD_CLOEXEC } else { 0 })
                | (if entry.clofork { FD_CLOFORK } else { 0 })),
            F_SETFD => {
                entry.cloexec = arg & FD_CLOEXEC != 0;
                entry.clofork = arg & FD_CLOFORK != 0;
                Ok(0)
            }
            F_GETFL => Ok(entry.accmode
                | if entry.nonblock { O_NONBLOCK } else { 0 }
                | if entry.append { O_APPEND } else { 0 }),
            F_SETFL => {
                entry.nonblock = arg & O_NONBLOCK != 0;
                entry.append = arg & O_APPEND != 0;
                Ok(0)
            }
            _ => Err(errno("fcntl", EINVAL)),
        }
    }

    /// `fstat(fd)`: size and mode of the descriptor's file.
    /// The mode's permission bits are the stored
    /// attributes, so a `setattrlist` mode change reads
    /// back here.
    pub fn fstat(&self, fd: i32) -> Result<GuestStat, DarwinError> {
        let entry = self.entry(fd)?;
        match &entry.target {
            FdTarget::File(file) => {
                let state = file.borrow();
                Ok(GuestStat {
                    size: state.data.len() as u64,
                    mode: 0o100000 | state.attrs.mode,
                })
            }
            FdTarget::PipeRead(pipe) | FdTarget::PipeWrite(pipe) => {
                Ok(GuestStat {
                    size: pipe.borrow().buf.len() as u64,
                    mode: 0o010644, // S_IFIFO | 0644
                })
            }
            FdTarget::Null => Ok(GuestStat {
                size: 0,
                mode: 0o020000 | self.null_attrs.mode,
            }),
            FdTarget::Dir(dir) => Ok(GuestStat {
                size: 0,
                mode: 0o040000
                    | self
                        .dir_attrs
                        .get(&dir.borrow().path)
                        .map(|a| a.mode)
                        .unwrap_or(0o755),
            }),
        }
    }

    /// `stat(path)`: size and mode of a registered file or
    /// directory.
    pub fn stat(&self, path: &str) -> Result<GuestStat, DarwinError> {
        if path == "/dev/null" {
            return Ok(GuestStat {
                size: 0,
                mode: 0o020000 | self.null_attrs.mode,
            });
        }
        if self.dirs.contains_key(path) {
            return Ok(GuestStat {
                size: 0,
                mode: 0o040000
                    | self.dir_attrs.get(path).map(|a| a.mode).unwrap_or(0o755),
            });
        }
        let file = self.files.get(path).ok_or(DarwinError::InvalidArgument {
            call: "stat unknown path",
            value: 2, // ENOENT
        })?;
        let state = file.borrow();
        Ok(GuestStat {
            size: state.data.len() as u64,
            mode: 0o100000 | state.attrs.mode,
        })
    }
}

impl Default for GuestFdTable {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table_with_file() -> GuestFdTable {
        let mut table = GuestFdTable::new();
        table.add_file("/test.txt", b"0123456789");
        table
    }

    #[test]
    fn open_read_seek_close_round_trip() {
        let mut table = table_with_file();
        let fd = table.open("/test.txt", O_RDONLY).unwrap();
        assert_eq!(fd, 3);
        assert_eq!(table.read(fd, 4).unwrap(), b"0123");
        assert_eq!(table.lseek(fd, 0, SEEK_SET).unwrap(), 0);
        assert_eq!(table.read(fd, 10).unwrap(), b"0123456789");
        assert_eq!(table.read(fd, 10).unwrap(), b"");
        assert_eq!(table.lseek(fd, -2, SEEK_END).unwrap(), 8);
        assert_eq!(table.read(fd, 10).unwrap(), b"89");
        table.close(fd).unwrap();
        assert!(table.close(fd).is_err());
        assert_eq!(table.open_count(), 0);
    }

    #[test]
    fn open_missing_path_errors_and_creat_makes_one() {
        let mut table = table_with_file();
        assert!(table.open("/nope.txt", O_RDONLY).is_err());
        let fd = table.open("/new.txt", O_CREAT | O_RDWR).unwrap();
        assert_eq!(table.write(fd, b"hello").unwrap(), 5);
        assert_eq!(table.lseek(fd, 0, SEEK_SET).unwrap(), 0);
        assert_eq!(table.read(fd, 5).unwrap(), b"hello");
        assert_eq!(table.file_bytes("/new.txt").unwrap(), b"hello");
        assert!(table.open("/new.txt", O_CREAT | O_EXCL).is_err());
    }

    #[test]
    fn write_truncate_and_ftruncate_resize() {
        let mut table = table_with_file();
        let fd = table.open("/test.txt", O_RDWR).unwrap();
        table.ftruncate(fd, 4).unwrap();
        assert_eq!(table.fstat(fd).unwrap().size, 4);
        assert_eq!(table.read(fd, 10).unwrap(), b"0123");
        table.ftruncate(fd, 8).unwrap();
        assert_eq!(table.file_bytes("/test.txt").unwrap(), b"0123\0\0\0\0");
        table.truncate("/test.txt", 2).unwrap();
        assert_eq!(table.file_bytes("/test.txt").unwrap(), b"01");
        table.close(fd).unwrap();
    }

    #[test]
    fn dup_shares_the_offset_and_dup2_aliases() {
        let mut table = table_with_file();
        let fd = table.open("/test.txt", O_RDONLY).unwrap();
        let dup = table.dup(fd).unwrap();
        assert_eq!(table.read(fd, 3).unwrap(), b"012");
        // The alias sees the shared offset: the next read
        // continues at 3, not at 0.
        assert_eq!(table.read(dup, 3).unwrap(), b"345");
        let target = table.open("/other.txt", O_CREAT | O_RDWR).unwrap();
        table.dup2(fd, target).unwrap();
        assert_eq!(table.read(target, 2).unwrap(), b"67");
        table.close(fd).unwrap();
        table.close(dup).unwrap();
        table.close(target).unwrap();
    }

    #[test]
    fn pipe_carries_bytes_and_reads_empty_as_zero() {
        let mut table = GuestFdTable::new();
        let (read, write) = table.pipe();
        assert_eq!(table.read(read, 4).unwrap(), b"");
        assert_eq!(table.write(write, b"abcd").unwrap(), 4);
        assert_eq!(table.fstat(read).unwrap().size, 4);
        assert_eq!(table.read(read, 2).unwrap(), b"ab");
        assert_eq!(table.read(read, 10).unwrap(), b"cd");
        assert_eq!(table.read(read, 1).unwrap(), b"");
        assert!(table.lseek(read, 0, SEEK_SET).is_err());
        assert!(table.read(write, 1).is_err());
        assert!(table.write(read, b"x").is_err());
    }

    #[test]
    fn openat_resolves_against_cwd_and_dirfd() {
        let mut table = table_with_file();
        // AT_FDCWD: the relative path is looked up as given.
        let fd = table.open_at(AT_FDCWD, "/test.txt", O_RDONLY).unwrap();
        assert_eq!(table.read(fd, 4).unwrap(), b"0123");
        table.close(fd).unwrap();
        // A directory fd anchors a relative path.
        table.add_dir("/data", &["a.txt", "sub/"]);
        table.add_file("/data/a.txt", b"abc");
        let dirfd = table.open("/data", O_RDONLY).unwrap();
        let fd2 = table.open_at(dirfd, "a.txt", O_RDONLY).unwrap();
        assert_eq!(table.read(fd2, 3).unwrap(), b"abc");
        // A non-directory dirfd is rejected.
        let filefd = table.open("/test.txt", O_RDONLY).unwrap();
        assert!(table.open_at(filefd, "a.txt", O_RDONLY).is_err());
        // fstatat follows the same resolution.
        assert_eq!(
            table.stat_at(dirfd, "a.txt").unwrap().size,
            3
        );
        assert_eq!(
            table.stat_at(AT_FDCWD, "/data").unwrap().mode,
            0o040755
        );
        table.close(dirfd).unwrap();
        table.close(fd2).unwrap();
        table.close(filefd).unwrap();
    }

    #[test]
    fn readv_and_writev_move_iovecs_in_order() {
        let mut table = table_with_file();
        let fd = table.open("/test.txt", O_RDONLY).unwrap();
        let chunks = table.readv(fd, &[3, 3, 10]).unwrap();
        assert_eq!(chunks, vec![b"012".to_vec(), b"345".to_vec(), b"6789".to_vec()]);
        // A short read stops the vector: the next iovec is not read.
        // Opens of one path share the file offset, so seek back
        // to the start first.
        let fd2 = table.open("/test.txt", O_RDONLY).unwrap();
        table.lseek(fd2, 0, SEEK_SET).unwrap();
        let chunks = table.readv(fd2, &[8, 8]).unwrap();
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0], b"01234567".to_vec());
        assert_eq!(chunks[1], b"89".to_vec());
        let wfd = table.open("/out.txt", O_CREAT | O_RDWR).unwrap();
        assert_eq!(
            table.writev(wfd, &[b"foo", b"bar", b"baz"]).unwrap(),
            9
        );
        assert_eq!(table.file_bytes("/out.txt").unwrap(), b"foobarbaz");
        table.close(fd).unwrap();
        table.close(fd2).unwrap();
        table.close(wfd).unwrap();
    }

    #[test]
    fn getdirentries64_packs_dirents_and_tracks_position() {
        let mut table = table_with_file();
        table.add_dir("/data", &["a.txt", "b.txt", "sub/"]);
        let fd = table.open("/data", O_RDONLY).unwrap();
        // A record for "a.txt" is 32 bytes (21 + 6, rounded up).
        let (bytes, pos) = table.getdirentries64(fd, 32).unwrap();
        assert_eq!(bytes.len(), 32);
        assert_eq!(pos, 1);
        let ino = u64::from_le_bytes(bytes[0..8].try_into().unwrap());
        assert_ne!(ino, 0);
        assert_eq!(u64::from_le_bytes(bytes[8..16].try_into().unwrap()), 1);
        assert_eq!(u16::from_le_bytes(bytes[16..18].try_into().unwrap()), 32);
        assert_eq!(u16::from_le_bytes(bytes[18..20].try_into().unwrap()), 5);
        assert_eq!(bytes[20], DT_REG);
        assert_eq!(&bytes[21..26], b"a.txt");
        assert_eq!(bytes[26], 0);
        // The rest fits in one call; the subdirectory has DT_DIR.
        let (rest, pos) = table.getdirentries64(fd, 4096).unwrap();
        assert_eq!(pos, 3);
        assert_eq!(rest.len(), 64);
        assert_eq!(rest[20], DT_REG); // b.txt
        assert_eq!(rest[32 + 20], DT_DIR); // sub/
        // At the end, nothing more comes back.
        let (empty, pos) = table.getdirentries64(fd, 4096).unwrap();
        assert!(empty.is_empty());
        assert_eq!(pos, 3);
        // A buffer too small for one record returns nothing.
        let fd2 = table.open("/data", O_RDONLY).unwrap();
        let (tiny, pos) = table.getdirentries64(fd2, 16).unwrap();
        assert!(tiny.is_empty());
        assert_eq!(pos, 0);
        // Reading a directory fd as a file, and listing a file
        // fd as a directory, are both errors.
        assert!(table.read(fd, 4).is_err());
        let filefd = table.open("/test.txt", O_RDONLY).unwrap();
        assert!(table.getdirentries64(filefd, 4096).is_err());
        table.close(fd).unwrap();
        table.close(fd2).unwrap();
        table.close(filefd).unwrap();
    }

    fn errno_of<T: std::fmt::Debug>(result: Result<T, DarwinError>) -> i32 {
        match result {
            Err(DarwinError::SystemCall { errno, .. }) => errno,
            other => panic!("expected an errno error, got {other:?}"),
        }
    }

    #[test]
    fn pipe2_rejects_unknown_flags_without_allocating() {
        let mut table = GuestFdTable::new();
        assert_eq!(errno_of(table.pipe2(O_APPEND)), EINVAL);
        assert_eq!(errno_of(table.pipe2(0x1)), EINVAL);
        assert_eq!(table.open_count(), 0);
        // Every accepted bit together is fine.
        let (read, write) = table
            .pipe2(O_NONBLOCK | O_CLOEXEC | O_CLOFORK)
            .unwrap();
        assert_eq!(table.open_count(), 2);
        table.close(read).unwrap();
        table.close(write).unwrap();
    }

    #[test]
    fn pipe2_cloexec_nonblock_wakeup_pair_round_trip() {
        let mut table = GuestFdTable::new();
        let (read, write) = table.pipe2(O_CLOEXEC | O_NONBLOCK).unwrap();
        // Both ends are born close-on-exec and nonblocking.
        for fd in [read, write] {
            assert_eq!(table.fcntl(fd, F_GETFD, 0).unwrap(), FD_CLOEXEC);
            assert_eq!(
                table.fcntl(fd, F_GETFL, 0).unwrap() & O_NONBLOCK,
                O_NONBLOCK
            );
        }
        // The wakeup-pair shape: an empty nonblocking read
        // would block, so it fails EAGAIN; after the write
        // end signals, the byte is there to drain.
        assert_eq!(errno_of(table.read(read, 1)), EAGAIN);
        assert_eq!(table.write(write, b"w").unwrap(), 1);
        assert_eq!(table.read(read, 1).unwrap(), b"w");
        assert_eq!(errno_of(table.read(read, 1)), EAGAIN);
        // Once the last writer closes, the same read is EOF.
        table.close(write).unwrap();
        assert_eq!(table.read(read, 1).unwrap(), b"");
        table.close(read).unwrap();
    }

    #[test]
    fn pipe_write_without_readers_is_epipe() {
        let mut table = GuestFdTable::new();
        let (read, write) = table.pipe();
        table.close(read).unwrap();
        assert_eq!(errno_of(table.write(write, b"x")), EPIPE);
        table.close(write).unwrap();
    }

    #[test]
    fn dup3_validates_flags_identity_and_range() {
        let mut table = table_with_file();
        let fd = table.open("/test.txt", O_RDONLY).unwrap();
        assert_eq!(errno_of(table.dup3(fd, fd, 0)), EINVAL);
        assert_eq!(errno_of(table.dup3(fd, 9, O_NONBLOCK)), EINVAL);
        assert_eq!(errno_of(table.dup3(fd, 9, O_APPEND)), EINVAL);
        assert_eq!(errno_of(table.dup3(99, 9, 0)), EBADF);
        assert_eq!(errno_of(table.dup3(fd, -1, 0)), EBADF);
        assert_eq!(errno_of(table.dup3(fd, MAX_GUEST_FD, 0)), EBADF);
        // None of the failures installed anything.
        assert!(!table.is_open(9));
        table.close(fd).unwrap();
    }

    #[test]
    fn dup3_replaces_target_and_sets_descriptor_flags() {
        let mut table = table_with_file();
        let (pipe_read, pipe_write) = table.pipe();
        let file = table.open("/test.txt", O_RDONLY).unwrap();
        // Replace the pipe write end with the file: the pipe
        // loses its only writer, so its read end drains to
        // EOF, and writes to the replaced number now land on
        // the file description instead.
        table.dup3(file, pipe_write, O_CLOEXEC | O_CLOFORK).unwrap();
        assert_eq!(
            table.fcntl(pipe_write, F_GETFD, 0).unwrap(),
            FD_CLOEXEC | FD_CLOFORK
        );
        assert_eq!(table.read(pipe_read, 4).unwrap(), b"");
        assert_eq!(table.read(pipe_write, 3).unwrap(), b"012");
        // A dup3 without the flags clears both bits, and a
        // plain dup clears them too.
        table.dup3(file, pipe_write, 0).unwrap();
        assert_eq!(table.fcntl(pipe_write, F_GETFD, 0).unwrap(), 0);
        let alias = table.dup(pipe_write).unwrap();
        assert_eq!(table.fcntl(alias, F_GETFD, 0).unwrap(), 0);
        table.close(pipe_read).unwrap();
        table.close(pipe_write).unwrap();
        table.close(file).unwrap();
        table.close(alias).unwrap();
    }

    #[test]
    fn dup3_onto_a_pipe_read_end_moves_the_reader() {
        let mut table = GuestFdTable::new();
        let (read_a, write_a) = table.pipe();
        let (read_b, write_b) = table.pipe();
        table.write(write_b, b"bee").unwrap();
        // Replace pipe A's read end with pipe B's: reads on
        // the number now drain B, and A's write end has no
        // readers left.
        table.dup3(read_b, read_a, 0).unwrap();
        assert_eq!(table.read(read_a, 3).unwrap(), b"bee");
        assert_eq!(errno_of(table.write(write_a, b"x")), EPIPE);
        table.close(read_a).unwrap();
        table.close(write_a).unwrap();
        table.close(read_b).unwrap();
        table.close(write_b).unwrap();
    }

    #[test]
    fn fcntl_moves_descriptor_and_status_flags() {
        let mut table = GuestFdTable::new();
        let (read, _write) = table.pipe2(O_NONBLOCK).unwrap();
        assert_eq!(table.fcntl(read, F_GETFD, 0).unwrap(), 0);
        table.fcntl(read, F_SETFD, FD_CLOEXEC).unwrap();
        assert_eq!(table.fcntl(read, F_GETFD, 0).unwrap(), FD_CLOEXEC);
        // Clearing O_NONBLOCK returns the empty read to the
        // model's blocking answer of 0.
        table.fcntl(read, F_SETFL, 0).unwrap();
        assert_eq!(table.read(read, 1).unwrap(), b"");
        table.fcntl(read, F_SETFL, O_NONBLOCK).unwrap();
        assert_eq!(errno_of(table.read(read, 1)), EAGAIN);
        assert_eq!(errno_of(table.fcntl(99, F_GETFD, 0)), EBADF);
        assert_eq!(errno_of(table.fcntl(read, 77, 0)), EINVAL);
        table.close(read).unwrap();
        table.close(_write).unwrap();
    }

    #[test]
    fn open_cloexec_flag_is_visible_through_fcntl() {
        let mut table = table_with_file();
        let fd = table.open("/test.txt", O_RDONLY | O_CLOEXEC).unwrap();
        assert_eq!(table.fcntl(fd, F_GETFD, 0).unwrap(), FD_CLOEXEC);
        table.close(fd).unwrap();
    }

    #[test]
    fn dev_null_and_fsync() {
        let mut table = GuestFdTable::new();
        let fd = table.open("/dev/null", O_WRONLY).unwrap();
        assert_eq!(table.write(fd, b"junk").unwrap(), 4);
        assert_eq!(table.read(fd, 4).unwrap(), b"");
        assert_eq!(table.fstat(fd).unwrap().mode, NULL_DEVICE_MODE);
        table.fsync(fd).unwrap();
        assert!(table.fsync(99).is_err());
        assert_eq!(table.stat("/dev/null").unwrap().mode, NULL_DEVICE_MODE);
        assert!(table.stat("/nope.txt").is_err());
    }
}
