//! XNU-grounded syscall table and guest syscall dispatch.
//!
//! Milestone 37. The numbers below are the real Darwin numbers,
//! checked against Apple's open-source XNU, release xnu-8796
//! (the same release HakiOS runs):
//!
//! - BSD syscalls: `bsd/kern/syscalls.master` at
//!   https://github.com/apple-oss-distributions/xnu/blob/rel/xnu-8796/bsd/kern/syscalls.master
//! - Mach traps: `osfmk/kern/syscall_sw.c` in the same tree. A
//!   Mach trap number is the negative of its index in the
//!   `mach_trap_table` there (mach_msg_trap is entry 31, so -31).
//!
//! The audit found two wrong numbers in the old constants:
//! `SYS_THREAD_SELFID` was 100, but 100 is `getpriority` in
//! syscalls.master; `thread_selfid` is 372. `SYS_PTHREAD_CREATE`
//! was 104, but 104 is `bind`, and there is no BSD `pthread_create`
//! syscall at all; thread creation is `bsdthread_create`, 360.
//! Both are fixed here. Everything else the runtime already had
//! (exit 1, read 3, write 4, open 5, close 6, getpid 20, kill 37,
//! sigaction 46, munmap 73, mprotect 74, madvise 75, gettimeofday
//! 116, mmap 197, sysctl 202) matches the master file.
//!
//! Milestone 46 added the file syscalls, and checking them
//! corrected four more assumptions: `stat` is 188, not 38 (38
//! is the old `stat`, now `sys_crossarch_trap`); `fstat` is
//! 189, not 62 (62 is the old `fstat`, now `enosys`); `lseek`
//! is 199, not 19 (19 is the old `lseek`, now `enosys`);
//! `truncate` and `ftruncate` are 200 and 201, not 129 and
//! 130 (both old, now `enosys`). `sbrk` has no live number:
//! 69 is the old slot, now `enosys`, and the call is emulated
//! in userspace by the heap break.
//!
//! Milestone 51 adds the round 3 file syscalls, all checked
//! against the same master file: `readv` 120, `writev` 121,
//! `getdirentries64` 344, `openat` 463, `fstatat` 469. The
//! Mach traps round 2 is checked against
//! `osfmk/kern/syscall_sw.c` in the same release: mod_refs
//! -19, move_member -20, insert_right -21, insert_member -22,
//! extract_member -23, construct -24, destruct -25,
//! get_attributes -40, request_notification -77. Three
//! operations are NOT traps in real XNU: `mach_port_extract_right`,
//! `mach_port_destroy`, and `mach_port_set_attributes` are MIG
//! routines over `mach_msg`, so they have no trap number and
//! the registry implements them directly.
//!
//! Milestone 56 adds the event syscalls, again checked against
//! the same master file: `select` 93, `poll` 230, `kqueue` 362,
//! `kevent` 363, `kevent64` 369, `pselect` 394. The audit
//! corrected two more guesses: 87 is not `poll` (87 is the old
//! `gethostname`, now `enosys`) and 117 is not `select` (117 is
//! `getrusage`). `nanosleep`, `usleep`, and `clock_gettime`
//! appear nowhere in the master file: they are libSystem calls
//! built on Mach waits, so the layer emulates the sleeps on its
//! caller-controlled clock and `clock_gettime` already reads
//! that clock. `ppoll` is Linux-only and has no Darwin number.
//!
//! Milestone 60 adds the round 4 entries, all read from the same
//! master file: fork 2, link 9, unlink 10, chdir 12, fchdir 13,
//! mknod 14, chmod 15, chown 16, getfsstat 18, setuid 23, getuid
//! 24, geteuid 25, ptrace 26, recvmsg 27, sendmsg 28, recvfrom
//! 29, accept 30, getpeername 31, getsockname 32, access 33,
//! getppid 39, getegid 43, getgid 47, sigprocmask 48, getlogin
//! 49, acct 51, sigpending 52, sigaltstack 53, ioctl 54, reboot
//! 55, revoke 56, symlink 57, readlink 58, execve 59, umask 60,
//! chroot 61, msync 65, vfork 66, getgroups 79, setgroups 80,
//! getpgrp 81, setpgid 82, setitimer 83, getitimer 86,
//! getdtablesize 89, fcntl 92, setpriority 96, socket 97,
//! connect 98, getpriority 100, bind 104, setsockopt 105,
//! listen 106, getsockopt 118, settimeofday 122, fchown 123,
//! fchmod 124, setreuid 126, setregid 127, rename 128, flock
//! 131, mkfifo 132, sendto 133, shutdown 134, socketpair 135,
//! mkdir 136, rmdir 137, utimes 138, futimes 139, adjtime 140,
//! setsid 147, getpgid 151, setprivexec 152, pread 153. The
//! table stays sorted by number; a test asserts that.
//!
//!
//! Milestone 73 adds the process/file batch, every number read
//! live from the same master file: chflags 34, fchflags 35,
//! sync 36, sigsuspend 111, getrusage 117, gethostuuid 142,
//! pwrite 154, statfs 157, fstatfs 158, waitid 173, fdatasync
//! 187, lstat 190, pathconf 191, fpathconf 192, getrlimit 194,
//! setrlimit 195, mlock 203, munlock 204, getxattr 234,
//! fgetxattr 235, setxattr 236, fsetxattr 237, removexattr
//! 238, fremovexattr 239, listxattr 240, flistxattr 241,
//! posix_spawn 244, getsid 310, issetugid 327, renameat 465,
//! faccessat 466, fchmodat 467, fchownat 468, linkat 471,
//! unlinkat 472, readlinkat 473, symlinkat 474, mkdirat 475,
//! getentropy 500, preadv 540, pwritev 541, freadlink 551.
//! Dispatch for the batch lives in `round4`. Mach notification
//! numbers there come from `osfmk/mach/notify.h` in the same
//! release (MACH_NOTIFY_FIRST is octal 0100, so dead-name is
//! 72), and message dispositions from `osfmk/mach/message.h`.
//!
//! Milestone 78 adds the IPC and audit batch, every number
//! read live from the same master file: setlogin 50, swapon
//! 85, quotactl 165, minherit 250, semsys 251, msgsys 252,
//! shmsys 253, semctl 254, semget 255, semop 256, msgctl 258,
//! msgget 259, msgsnd 260, msgrcv 261, shmat 262, shmctl 263,
//! shmdt 264, shmget 265, shm_open 266, shm_unlink 267,
//! sem_open 268, sem_close 269, sem_unlink 270, sem_wait 271,
//! sem_trywait 272, sem_post 273, mlockall 324, munlockall
//! 325, __sigwait 330, sendfile 337, stat64 338, fstat64 339,
//! lstat64 340, statfs64 345, fstatfs64 346, getfsstat64 347,
//! audit 350, auditon 351, getauid 353, setauid 354,
//! getaudit_addr 357, setaudit_addr 358, auditctl 359, lchown
//! 364. The SysV entries sit behind SYSV_SEM, SYSV_MSG, and
//! SYSV_SHM in the master file; those options are on in the
//! shipped kernel configuration, so the live entries are the
//! ones above, not the `nosys` fallbacks. 257 and 355 stay
//! unnamed: 257 is the old semop slot and 355 the old
//! getaudit slot, both `enosys` now. Dispatch for the batch
//! lives in `round5`.
//!
//! Milestone 82 adds the threading and event batch, every
//! number read live from the same master file: the psynch
//! block 297-309 (psynch_rw_longrdlock, psynch_rw_yieldwrlock,
//! psynch_rw_downgrade, psynch_rw_upgrade, psynch_mutexwait,
//! psynch_mutexdrop, psynch_cvbroad, psynch_cvsignal,
//! psynch_cvwait, psynch_rw_rdlock, psynch_rw_wrlock,
//! psynch_rw_unlock, psynch_rw_unlock2), settid_with_pid 311,
//! psynch_cvclrprepost 312, __semwait_signal 334,
//! __pthread_chdir 348, __pthread_fchdir 349, workq_open 367,
//! workq_kernreturn 368, ledger 373, kevent_qos 374,
//! kevent_id 375, __sigwait_nocancel 422,
//! __semwait_signal_nocancel 423, fstatat64 470,
//! getattrlistat 476, proc_trace_log 477, openbyid_np 479,
//! thread_selfusage 482, sys_ulock_wait 515, sys_ulock_wake
//! 516, kqueue_workloop_ctl 530, sys_ulock_wait2 544. 365 and
//! 376-379 stay unnamed: all five are `nosys` in the master
//! file (365 is the old stack_snapshot slot). Dispatch for
//! the batch lives in `round6`.
//!
//! The setattrlist family is tabled with its dispatch in
//! `setattrlist`: setattrlist 221, fsetattrlist 229,
//! setattrlistat 524, all read from the same master file.
//!
//! Guest dispatch mirrors the objc_msgSend bridge (Milestone 18):
//! guest code calls a small stub with the syscall number in x16
//! and arguments in x0-x5, as a real `svc #0x80` would. The stub
//! saves the call into a gate record and returns a sentinel in
//! x0; the guest checks for it and returns to the host, the host
//! dispatches through `DarwinLayer::syscall`, and re-enters the
//! guest at the saved link register with the result in x0. A real
//! `svc` cannot be used: on native ARM64 it would trap to the
//! host Linux kernel, not to this runtime.

use super::{DarwinError, DarwinLayer, DarwinCompat};
use guest_memory::{MemoryError, RealMapping, PROT_READ, PROT_WRITE};
use native_executor::{enter_guest, ExecutorError, GuestState};
use std::fmt;

// ---------------------------------------------------------------
// The table
// ---------------------------------------------------------------

/// One BSD syscall: its Darwin number and its name in
/// syscalls.master (rel/xnu-8796).
pub static SYSCALL_TABLE: &[(u32, &str)] = &[
    (1, "exit"),
    (2, "fork"),
    (3, "read"),
    (4, "write"),
    (5, "open"),
    (6, "close"),
    (7, "wait4"),
    (9, "link"),
    (10, "unlink"),
    (12, "chdir"),
    (13, "fchdir"),
    (14, "mknod"),
    (15, "chmod"),
    (16, "chown"),
    (18, "getfsstat"),
    (20, "getpid"),
    (23, "setuid"),
    (24, "getuid"),
    (25, "geteuid"),
    (26, "ptrace"),
    (27, "recvmsg"),
    (28, "sendmsg"),
    (29, "recvfrom"),
    (30, "accept"),
    (31, "getpeername"),
    (32, "getsockname"),
    (33, "access"),
    (34, "chflags"),
    (35, "fchflags"),
    (36, "sync"),
    (37, "kill"),
    (39, "getppid"),
    (41, "dup"),
    (42, "pipe"),
    (43, "getegid"),
    (46, "sigaction"),
    (47, "getgid"),
    (48, "sigprocmask"),
    (49, "getlogin"),
    (50, "setlogin"),
    (51, "acct"),
    (52, "sigpending"),
    (53, "sigaltstack"),
    (54, "ioctl"),
    (55, "reboot"),
    (56, "revoke"),
    (57, "symlink"),
    (58, "readlink"),
    (59, "execve"),
    (60, "umask"),
    (61, "chroot"),
    (65, "msync"),
    (66, "vfork"),
    (69, "sbrk"),
    (73, "munmap"),
    (74, "mprotect"),
    (75, "madvise"),
    (78, "mincore"),
    (79, "getgroups"),
    (80, "setgroups"),
    (81, "getpgrp"),
    (82, "setpgid"),
    (83, "setitimer"),
    (85, "swapon"),
    (86, "getitimer"),
    (89, "getdtablesize"),
    (90, "dup2"),
    (92, "fcntl"),
    (93, "select"),
    (95, "fsync"),
    (96, "setpriority"),
    (97, "socket"),
    (98, "connect"),
    (100, "getpriority"),
    (104, "bind"),
    (105, "setsockopt"),
    (106, "listen"),
    (111, "sigsuspend"),
    (116, "gettimeofday"),
    (117, "getrusage"),
    (118, "getsockopt"),
    (120, "readv"),
    (121, "writev"),
    (122, "settimeofday"),
    (123, "fchown"),
    (124, "fchmod"),
    (126, "setreuid"),
    (127, "setregid"),
    (128, "rename"),
    (131, "flock"),
    (132, "mkfifo"),
    (133, "sendto"),
    (134, "shutdown"),
    (135, "socketpair"),
    (136, "mkdir"),
    (137, "rmdir"),
    (138, "utimes"),
    (139, "futimes"),
    (140, "adjtime"),
    (142, "gethostuuid"),
    (147, "setsid"),
    // Darwin 27 filled the two unused slots after setsid:
    // pipe2 148, dup3 149 (round 22 reference). They have
    // no entry in the xnu-8796 master file this table was
    // checked against; the numbers are Darwin 27's.
    (148, "pipe2"),
    (149, "dup3"),
    (151, "getpgid"),
    (152, "setprivexec"),
    (153, "pread"),
    (154, "pwrite"),
    (157, "statfs"),
    (158, "fstatfs"),
    (165, "quotactl"),
    (173, "waitid"),
    (187, "fdatasync"),
    (188, "stat"),
    (189, "fstat"),
    (190, "lstat"),
    (191, "pathconf"),
    (192, "fpathconf"),
    (194, "getrlimit"),
    (195, "setrlimit"),
    (197, "mmap"),
    (199, "lseek"),
    (200, "truncate"),
    (201, "ftruncate"),
    (202, "sysctl"),
    (203, "mlock"),
    (204, "munlock"),
    (221, "setattrlist"),
    (229, "fsetattrlist"),
    (230, "poll"),
    (234, "getxattr"),
    (235, "fgetxattr"),
    (236, "setxattr"),
    (237, "fsetxattr"),
    (238, "removexattr"),
    (239, "fremovexattr"),
    (240, "listxattr"),
    (241, "flistxattr"),
    (244, "posix_spawn"),
    (250, "minherit"),
    (251, "semsys"),
    (252, "msgsys"),
    (253, "shmsys"),
    (254, "semctl"),
    (255, "semget"),
    (256, "semop"),
    (258, "msgctl"),
    (259, "msgget"),
    (260, "msgsnd"),
    (261, "msgrcv"),
    (262, "shmat"),
    (263, "shmctl"),
    (264, "shmdt"),
    (265, "shmget"),
    (266, "shm_open"),
    (267, "shm_unlink"),
    (268, "sem_open"),
    (269, "sem_close"),
    (270, "sem_unlink"),
    (271, "sem_wait"),
    (272, "sem_trywait"),
    (273, "sem_post"),
    (274, "sysctlbyname"),
    (297, "psynch_rw_longrdlock"),
    (298, "psynch_rw_yieldwrlock"),
    (299, "psynch_rw_downgrade"),
    (300, "psynch_rw_upgrade"),
    (301, "psynch_mutexwait"),
    (302, "psynch_mutexdrop"),
    (303, "psynch_cvbroad"),
    (304, "psynch_cvsignal"),
    (305, "psynch_cvwait"),
    (306, "psynch_rw_rdlock"),
    (307, "psynch_rw_wrlock"),
    (308, "psynch_rw_unlock"),
    (309, "psynch_rw_unlock2"),
    (310, "getsid"),
    (311, "settid_with_pid"),
    (312, "psynch_cvclrprepost"),
    (324, "mlockall"),
    (325, "munlockall"),
    (327, "issetugid"),
    (328, "__pthread_kill"),
    (329, "__pthread_sigmask"),
    (330, "__sigwait"),
    (334, "__semwait_signal"),
    (337, "sendfile"),
    (338, "stat64"),
    (339, "fstat64"),
    (340, "lstat64"),
    (344, "getdirentries64"),
    (345, "statfs64"),
    (346, "fstatfs64"),
    (347, "getfsstat64"),
    (348, "__pthread_chdir"),
    (349, "__pthread_fchdir"),
    (350, "audit"),
    (351, "auditon"),
    (353, "getauid"),
    (354, "setauid"),
    (357, "getaudit_addr"),
    (358, "setaudit_addr"),
    (359, "auditctl"),
    (360, "bsdthread_create"),
    (361, "bsdthread_terminate"),
    (362, "kqueue"),
    (363, "kevent"),
    (364, "lchown"),
    (366, "bsdthread_register"),
    (367, "workq_open"),
    (368, "workq_kernreturn"),
    (369, "kevent64"),
    (372, "thread_selfid"),
    (373, "ledger"),
    (374, "kevent_qos"),
    (375, "kevent_id"),
    (394, "pselect"),
    (422, "__sigwait_nocancel"),
    (423, "__semwait_signal_nocancel"),
    (463, "openat"),
    (465, "renameat"),
    (466, "faccessat"),
    (467, "fchmodat"),
    (468, "fchownat"),
    (469, "fstatat"),
    (470, "fstatat64"),
    (471, "linkat"),
    (472, "unlinkat"),
    (473, "readlinkat"),
    (474, "symlinkat"),
    (475, "mkdirat"),
    (476, "getattrlistat"),
    (477, "proc_trace_log"),
    (478, "bsdthread_ctl"),
    (479, "openbyid_np"),
    (482, "thread_selfusage"),
    (496, "mach_eventlink_signal"),
    (497, "mach_eventlink_wait_until"),
    (498, "mach_eventlink_signal_wait_until"),
    (500, "getentropy"),
    (515, "sys_ulock_wait"),
    (516, "sys_ulock_wake"),
    (524, "setattrlistat"),
    (530, "kqueue_workloop_ctl"),
    (540, "preadv"),
    (541, "pwritev"),
    (544, "sys_ulock_wait2"),
    (551, "freadlink"),
];

/// Name of a BSD syscall number, or None when the number is not
/// in the table. A number with no name here is still an
/// `UnsupportedSyscall` at dispatch time, not a guessed call.
pub fn syscall_name(number: u32) -> Option<&'static str> {
    SYSCALL_TABLE
        .iter()
        .find(|(n, _)| *n == number)
        .map(|(_, name)| *name)
}

/// Mach trap numbers, negative of the `mach_trap_table` index in
/// `osfmk/kern/syscall_sw.c` (rel/xnu-8796).
pub const MACH_TRAP_MACH_VM_ALLOCATE: i32 = -10;
pub const MACH_TRAP_MACH_VM_DEALLOCATE: i32 = -12;
pub const MACH_TRAP_MACH_VM_PROTECT: i32 = -14;
pub const MACH_TRAP_MACH_VM_MAP: i32 = -15;
pub const MACH_TRAP_MACH_PORT_ALLOCATE: i32 = -16;
pub const MACH_TRAP_MACH_PORT_DEALLOCATE: i32 = -18;
pub const MACH_TRAP_MACH_PORT_MOD_REFS: i32 = -19;
pub const MACH_TRAP_MACH_PORT_MOVE_MEMBER: i32 = -20;
pub const MACH_TRAP_MACH_PORT_INSERT_RIGHT: i32 = -21;
pub const MACH_TRAP_MACH_PORT_INSERT_MEMBER: i32 = -22;
pub const MACH_TRAP_MACH_PORT_EXTRACT_MEMBER: i32 = -23;
pub const MACH_TRAP_MACH_PORT_CONSTRUCT: i32 = -24;
pub const MACH_TRAP_MACH_PORT_DESTRUCT: i32 = -25;
pub const MACH_TRAP_MACH_PORT_GET_ATTRIBUTES: i32 = -40;
pub const MACH_TRAP_MACH_PORT_REQUEST_NOTIFICATION: i32 = -77;
pub const MACH_TRAP_MACH_REPLY_PORT: i32 = -26;
pub const MACH_TRAP_THREAD_SELF: i32 = -27;
pub const MACH_TRAP_TASK_SELF: i32 = -28;
pub const MACH_TRAP_HOST_SELF: i32 = -29;
pub const MACH_TRAP_MACH_MSG: i32 = -31;
pub const MACH_TRAP_MACH_MSG_OVERWRITE: i32 = -32;
pub const MACH_TRAP_SEMAPHORE_SIGNAL: i32 = -33;
pub const MACH_TRAP_SEMAPHORE_SIGNAL_ALL: i32 = -34;
pub const MACH_TRAP_SEMAPHORE_SIGNAL_THREAD: i32 = -35;
pub const MACH_TRAP_SEMAPHORE_WAIT: i32 = -36;
pub const MACH_TRAP_SEMAPHORE_WAIT_SIGNAL: i32 = -37;
pub const MACH_TRAP_SEMAPHORE_TIMEDWAIT: i32 = -38;

static MACH_TRAP_TABLE: &[(i32, &str)] = &[
    (MACH_TRAP_MACH_VM_ALLOCATE, "mach_vm_allocate"),
    (MACH_TRAP_MACH_VM_DEALLOCATE, "mach_vm_deallocate"),
    (MACH_TRAP_MACH_VM_PROTECT, "mach_vm_protect"),
    (MACH_TRAP_MACH_VM_MAP, "mach_vm_map"),
    (MACH_TRAP_MACH_PORT_ALLOCATE, "mach_port_allocate"),
    (MACH_TRAP_MACH_PORT_DEALLOCATE, "mach_port_deallocate"),
    (MACH_TRAP_MACH_PORT_MOD_REFS, "mach_port_mod_refs"),
    (MACH_TRAP_MACH_PORT_MOVE_MEMBER, "mach_port_move_member"),
    (MACH_TRAP_MACH_PORT_INSERT_RIGHT, "mach_port_insert_right"),
    (MACH_TRAP_MACH_PORT_INSERT_MEMBER, "mach_port_insert_member"),
    (MACH_TRAP_MACH_PORT_EXTRACT_MEMBER, "mach_port_extract_member"),
    (MACH_TRAP_MACH_PORT_CONSTRUCT, "mach_port_construct"),
    (MACH_TRAP_MACH_PORT_DESTRUCT, "mach_port_destruct"),
    (MACH_TRAP_MACH_PORT_GET_ATTRIBUTES, "mach_port_get_attributes"),
    (
        MACH_TRAP_MACH_PORT_REQUEST_NOTIFICATION,
        "mach_port_request_notification",
    ),
    (MACH_TRAP_MACH_REPLY_PORT, "mach_reply_port"),
    (MACH_TRAP_THREAD_SELF, "thread_self_trap"),
    (MACH_TRAP_TASK_SELF, "task_self_trap"),
    (MACH_TRAP_HOST_SELF, "host_self_trap"),
    (MACH_TRAP_MACH_MSG, "mach_msg_trap"),
    (MACH_TRAP_MACH_MSG_OVERWRITE, "mach_msg_overwrite_trap"),
    (MACH_TRAP_SEMAPHORE_SIGNAL, "semaphore_signal_trap"),
    (MACH_TRAP_SEMAPHORE_SIGNAL_ALL, "semaphore_signal_all_trap"),
    (MACH_TRAP_SEMAPHORE_SIGNAL_THREAD, "semaphore_signal_thread_trap"),
    (MACH_TRAP_SEMAPHORE_WAIT, "semaphore_wait_trap"),
    (MACH_TRAP_SEMAPHORE_WAIT_SIGNAL, "semaphore_wait_signal_trap"),
    (MACH_TRAP_SEMAPHORE_TIMEDWAIT, "semaphore_timedwait_trap"),
];

/// Name of a Mach trap number, or None when the number is not a
/// known trap.
pub fn mach_trap_name(number: i32) -> Option<&'static str> {
    MACH_TRAP_TABLE
        .iter()
        .find(|(n, _)| *n == number)
        .map(|(_, name)| *name)
}

// ---------------------------------------------------------------
// Gate record and stub
// ---------------------------------------------------------------

/// Sentinel returned in x0 when the guest exits through the
/// syscall stub. The ASCII bytes "SYSCALL!" make it unmistakable
/// in a register dump, and no real return value is that pattern.
pub const SYSCALL_SENTINEL: u64 = u64::from_le_bytes(*b"SYSCALL!");

/// Maximum syscalls in one `run` before the bridge stops: a
/// guest loop that calls the stub forever must not hang the host.
pub const MAX_SYSCALL_CALLS: u64 = 10_000;

/// Gate record layout, in bytes. The stub writes the call here;
/// the host reads it and writes the result back.
pub const GATE_KIND: usize = 0x00;
pub const GATE_NUMBER: usize = 0x08; // x16
pub const GATE_ARG0: usize = 0x10; // x0..x5 at 0x10, 0x18, ... 0x38
pub const GATE_X19: usize = 0x40; // x19..x28 at 0x40, 0x48, ... 0x88
pub const GATE_FP: usize = 0x90; // x29
pub const GATE_LR: usize = 0x98; // x30, the re-entry pc
pub const GATE_SP: usize = 0xa0;
pub const GATE_RESULT: usize = 0xa8;
pub const GATE_RECORD_SIZE: usize = 0xb0;

/// Size of the syscall stub, in bytes: 21 instructions plus two
/// literal-pool words.
pub const SYSCALL_STUB_SIZE: usize = 100;

/// One gate record, as the host reads it after the guest exits.
#[derive(Debug, Clone)]
pub struct SyscallGateRecord {
    pub kind: u64,
    /// Syscall number, from x16.
    pub number: u64,
    /// Arguments x0..x5.
    pub args: [u64; 6],
    /// Callee-saved registers x19..x28.
    pub callee_saved: [u64; 10],
    pub fp: u64,
    /// Saved link register: the re-entry program counter.
    pub lr: u64,
    pub sp: u64,
}

#[derive(Debug)]
pub enum SyscallBridgeError {
    Memory(MemoryError),
    Executor(ExecutorError),
    BadGateKind(u64),
    TooManyCalls,
    AlreadyRunning,
}

impl fmt::Display for SyscallBridgeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Memory(e) => write!(f, "syscall bridge memory: {e}"),
            Self::Executor(e) => write!(f, "syscall bridge executor: {e}"),
            Self::BadGateKind(k) => write!(f, "bad syscall gate kind {k}"),
            Self::TooManyCalls => write!(f, "too many guest syscalls in one run"),
            Self::AlreadyRunning => {
                write!(f, "syscall bridge run loop is already running")
            }
        }
    }
}

impl std::error::Error for SyscallBridgeError {}

impl From<MemoryError> for SyscallBridgeError {
    fn from(e: MemoryError) -> Self {
        Self::Memory(e)
    }
}

impl From<ExecutorError> for SyscallBridgeError {
    fn from(e: ExecutorError) -> Self {
        Self::Executor(e)
    }
}

// ---------------------------------------------------------------
// AArch64 instruction encoders for the stub and for guest test
// code. Same encodings as the objc_msgSend bridge; each is
// checked against the NDK assembler's output in the unit tests.
// ---------------------------------------------------------------

/// `movz rd, #imm16`.
pub fn enc_movz(rd: u32, imm16: u16) -> u32 {
    0xd280_0000 | ((imm16 as u32) << 5) | rd
}

/// `ldr rt, label`: literal load, `byte_offset` from the
/// instruction to the pool word. Must be a multiple of 4.
pub fn enc_ldr_literal(rt: u32, byte_offset: i32) -> u32 {
    debug_assert_eq!(byte_offset % 4, 0);
    let imm19 = ((byte_offset / 4) as u32) & 0x7_ffff;
    0x5800_0000 | (imm19 << 5) | rt
}

/// `str rt, [rn, #byte_off]`: unsigned offset, scaled by 8.
pub fn enc_str_u64(rt: u32, rn: u32, byte_off: u32) -> u32 {
    0xf900_0000 | ((byte_off / 8) << 10) | (rn << 5) | rt
}

/// `stp rt, rt2, [rn, #byte_off]`: signed offset, scaled by 8.
pub fn enc_stp_x(rt: u32, rt2: u32, rn: u32, byte_off: i32) -> u32 {
    let imm7 = ((byte_off / 8) & 0x7f) as u32;
    0xa900_0000 | (imm7 << 15) | (rt2 << 10) | (rn << 5) | rt
}

/// `mov rd, sp` (add rd, sp, #0).
pub fn enc_mov_sp(rd: u32) -> u32 {
    0x9100_0000 | (31 << 5) | rd
}

/// `ret`.
pub fn enc_ret() -> u32 {
    0xd65f_03c0
}

/// `str x30, [sp, #-16]!`.
pub fn enc_push_lr() -> u32 {
    0xf81f_0ffe
}

/// `ldr x30, [sp], #16`.
pub fn enc_pop_lr() -> u32 {
    0xf841_07fe
}

/// `cmp xA, xB` (SUBS XZR, xA, xB).
pub fn enc_cmp_rr(a: u32, b: u32) -> u32 {
    0xeb00_001f | (b << 16) | (a << 5)
}

/// `b.cond label`: conditional branch `byte_off` bytes forward
/// from this instruction. `cond` is the AArch64 condition code
/// (0 EQ, 1 NE, ...). `byte_off` must be a multiple of 4.
pub fn enc_b_cond(cond: u32, byte_off: i32) -> u32 {
    debug_assert_eq!(byte_off % 4, 0);
    0x5400_0000 | (((byte_off / 4) as u32 & 0x7_ffff) << 5) | (cond & 0xf)
}

/// `blr xN`.
pub fn enc_blr(rn: u32) -> u32 {
    0xd63f_0000 | (rn << 5)
}

/// `add xD, xN, #imm12`.
pub fn enc_add_imm(rd: u32, rn: u32, imm12: u32) -> u32 {
    0x9100_0000 | ((imm12 & 0xfff) << 10) | (rn << 5) | rd
}

/// `mov rd, rn` (ORR rd, XZR, rn).
pub fn enc_mov_reg(rd: u32, rn: u32) -> u32 {
    0xaa00_03e0 | (rn << 16) | rd
}

/// `add rd, rn, rm`.
pub fn enc_add_rr(rd: u32, rn: u32, rm: u32) -> u32 {
    0x8b00_0000 | (rm << 16) | (rn << 5) | rd
}

fn push_u32(buf: &mut Vec<u8>, v: u32) {
    buf.extend_from_slice(&v.to_le_bytes());
}

fn push_u64(buf: &mut Vec<u8>, v: u64) {
    buf.extend_from_slice(&v.to_le_bytes());
}

/// Emit the syscall stub for a gate record at `gate_addr`.
/// The stub saves the call into the record and returns the
/// sentinel in x0.
///
/// Return path, which the guest must follow: the guest calls the
/// stub with `blr x17` (x17 holds the stub address, so x16 keeps
/// the syscall number), and the stub's final `ret` lands back in
/// guest code with x0 set to the sentinel. The guest then checks
/// x0 against the sentinel: on a match it restores x30 from its
/// prologue save and `ret`s to the host (the trampoline return
/// label), and the bridge dispatches and re-enters the guest at
/// the saved link register with the result in x0. On re-entry x0
/// holds the real result, the check falls through, and the guest
/// continues. Layout, 21 instructions plus two pool words
/// (100 bytes total):
///
/// ```text
/// 0    ldr x9, gate        ; pool at 84
/// 4    str x16, [x9, #0x08] ; number
/// 8    str x0..x5, [x9, #0x10..#0x38]
/// 32   stp x19..x28, [x9, #0x40..#0x80]
/// 52   str x29, [x9, #0x90]
/// 56   str x30, [x9, #0x98]
/// 60   mov x10, sp
/// 64   str x10, [x9, #0xa0]
/// 68   mov x0, #1
/// 72   str x0, [x9, #0x00] ; kind = 1
/// 76   ldr x0, sentinel    ; pool at 92
/// 80   ret
/// 84   .quad gate_addr
/// 92   .quad SYSCALL_SENTINEL
/// ```
pub fn emit_syscall_stub(gate_addr: u64) -> Vec<u8> {
    let mut buf = Vec::with_capacity(SYSCALL_STUB_SIZE);
    push_u32(&mut buf, enc_ldr_literal(9, 84));
    push_u32(&mut buf, enc_str_u64(16, 9, 0x08));
    for i in 0..6 {
        push_u32(&mut buf, enc_str_u64(i, 9, 0x10 + (i as u32) * 8));
    }
    for i in 0..5 {
        let lo = 19 + (i as u32) * 2;
        push_u32(&mut buf, enc_stp_x(lo, lo + 1, 9, 0x40 + (i as i32) * 16));
    }
    push_u32(&mut buf, enc_str_u64(29, 9, 0x90));
    push_u32(&mut buf, enc_str_u64(30, 9, 0x98));
    push_u32(&mut buf, enc_mov_sp(10));
    push_u32(&mut buf, enc_str_u64(10, 9, 0xa0));
    push_u32(&mut buf, enc_movz(0, 1));
    push_u32(&mut buf, enc_str_u64(0, 9, 0x00));
    push_u32(&mut buf, enc_ldr_literal(0, 16));
    push_u32(&mut buf, enc_ret());
    push_u64(&mut buf, gate_addr);
    push_u64(&mut buf, SYSCALL_SENTINEL);
    debug_assert_eq!(buf.len(), SYSCALL_STUB_SIZE);
    buf
}

// ---------------------------------------------------------------
// The bridge
// ---------------------------------------------------------------

/// Guest syscall dispatch through the trampoline, mirroring the
/// objc_msgSend bridge. Owns a zeroed gate page and the stub
/// mapping; guest addresses are the mappings' host addresses
/// (identity mapping, as in the rest of the runtime).
pub struct SyscallBridge {
    gate: RealMapping,
    gate_guest: u64,
    /// The stub mapping is held only to keep the code alive; its
    /// address is read from the mapping when asked for.
    stub: RealMapping,
    calls: u64,
    depth: u64,
    last_error: Option<DarwinError>,
}

impl SyscallBridge {
    pub fn new() -> Result<Self, SyscallBridgeError> {
        let gate =
            RealMapping::new_with_prot(&[0u8; 4096], PROT_READ | PROT_WRITE)?;
        let gate_guest = gate.as_ptr() as u64;
        let stub_bytes = emit_syscall_stub(gate_guest);
        let stub = RealMapping::new_exec(&stub_bytes)?;
        Ok(Self {
            gate,
            gate_guest,
            stub,
            calls: 0,
            depth: 0,
            last_error: None,
        })
    }

    /// Guest address of the gate record.
    pub fn gate_addr(&self) -> u64 {
        self.gate_guest
    }

    /// Guest address of the syscall stub.
    pub fn stub_addr(&self) -> u64 {
        self.stub.as_ptr() as u64
    }

    /// How many syscalls this bridge has dispatched.
    pub fn calls(&self) -> u64 {
        self.calls
    }

    /// The error from the last dispatched syscall, if it failed.
    /// A failed syscall returns -1 in x0 to the guest and the run
    /// continues; the error is kept here for the host to inspect.
    pub fn last_error(&self) -> Option<&DarwinError> {
        self.last_error.as_ref()
    }

    /// Run guest code at `entry`, dispatching every syscall the
    /// guest makes through the stub into `layer`. Returns the
    /// guest's final x0 when the guest returns without hitting
    /// the stub again.
    pub fn run(
        &mut self,
        layer: &mut DarwinLayer,
        entry: GuestState,
    ) -> Result<u64, SyscallBridgeError> {
        if self.depth > 0 {
            return Err(SyscallBridgeError::AlreadyRunning);
        }
        self.depth += 1;
        let result = self.run_loop(layer, entry);
        self.depth -= 1;
        result
    }

    fn run_loop(
        &mut self,
        layer: &mut DarwinLayer,
        entry: GuestState,
    ) -> Result<u64, SyscallBridgeError> {
        let mut state = entry;
        loop {
            let ret = enter_guest(&mut state)?;
            if ret != SYSCALL_SENTINEL {
                return Ok(ret);
            }
            self.calls += 1;
            if self.calls > MAX_SYSCALL_CALLS {
                return Err(SyscallBridgeError::TooManyCalls);
            }
            let rec = self.read_gate();
            if rec.kind != 1 {
                return Err(SyscallBridgeError::BadGateKind(rec.kind));
            }
            let number = rec.number as u32;
            let result = match layer.syscall(number, &rec.args) {
                Ok(value) => {
                    self.last_error = None;
                    value
                }
                // The guest called exit: end the run with its
                // code instead of dispatching again.
                Err(DarwinError::GuestExit(code)) => return Ok(code as u64),
                Err(e) => {
                    self.last_error = Some(e);
                    u64::MAX // -1: the Darwin error return
                }
            };
            self.write_result(result);
            // Re-enter at the saved link register, with the
            // result in x0, errno 0 in x1, the saved argument
            // registers x2-x5, and the callee-saved registers,
            // frame pointer, and stack pointer restored from the
            // record. x6-x18 are caller-saved and come back as 0;
            // correct guest code reloads them after a call.
            let mut next = GuestState {
                regs: [0; 31],
                sp: rec.sp,
                pc: rec.lr,
                tpidrro_el0: 0,
                vregs: [0; 8],
            };
            next.set_x(0, result);
            next.set_x(1, 0);
            for (i, value) in rec.args.iter().enumerate().skip(2) {
                next.set_x(i, *value);
            }
            for (i, value) in rec.callee_saved.iter().enumerate() {
                next.set_x(19 + i, *value);
            }
            next.set_x(29, rec.fp);
            state = next;
        }
    }

    /// Read the gate record the stub just wrote.
    fn read_gate(&self) -> SyscallGateRecord {
        let base = self.gate.as_ptr() as u64;
        let read_u64 = |off: usize| -> u64 {
            let p = (base + off as u64) as *const u64;
            unsafe { std::ptr::read_unaligned(p) }
        };
        let mut args = [0u64; 6];
        for i in 0..6 {
            args[i] = read_u64(GATE_ARG0 + i * 8);
        }
        let mut callee_saved = [0u64; 10];
        for i in 0..10 {
            callee_saved[i] = read_u64(GATE_X19 + i * 8);
        }
        SyscallGateRecord {
            kind: read_u64(GATE_KIND),
            number: read_u64(GATE_NUMBER),
            args,
            callee_saved,
            fp: read_u64(GATE_FP),
            lr: read_u64(GATE_LR),
            sp: read_u64(GATE_SP),
        }
    }

    fn write_result(&mut self, value: u64) {
        let base = self.gate.as_ptr() as u64;
        unsafe {
            std::ptr::write_unaligned(
                (base + GATE_RESULT as u64) as *mut u64,
                value,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn syscall_table_matches_xnu_8796() {
        // Spot-checked against bsd/kern/syscalls.master,
        // rel/xnu-8796. The two corrected numbers are asserted
        // here so a regression cannot silently restore them.
        assert_eq!(syscall_name(1), Some("exit"));
        assert_eq!(syscall_name(3), Some("read"));
        assert_eq!(syscall_name(4), Some("write"));
        assert_eq!(syscall_name(5), Some("open"));
        assert_eq!(syscall_name(6), Some("close"));
        assert_eq!(syscall_name(20), Some("getpid"));
        assert_eq!(syscall_name(37), Some("kill"));
        assert_eq!(syscall_name(46), Some("sigaction"));
        assert_eq!(syscall_name(73), Some("munmap"));
        assert_eq!(syscall_name(74), Some("mprotect"));
        assert_eq!(syscall_name(75), Some("madvise"));
        assert_eq!(syscall_name(116), Some("gettimeofday"));
        assert_eq!(syscall_name(197), Some("mmap"));
        assert_eq!(syscall_name(202), Some("sysctl"));
        assert_eq!(syscall_name(274), Some("sysctlbyname"));
        assert_eq!(syscall_name(328), Some("__pthread_kill"));
        assert_eq!(syscall_name(360), Some("bsdthread_create"));
        assert_eq!(syscall_name(361), Some("bsdthread_terminate"));
        assert_eq!(syscall_name(366), Some("bsdthread_register"));
        assert_eq!(syscall_name(372), Some("thread_selfid"));
        // Milestone 46: the file syscalls, checked against the
        // same master file.
        assert_eq!(syscall_name(7), Some("wait4"));
        assert_eq!(syscall_name(41), Some("dup"));
        assert_eq!(syscall_name(42), Some("pipe"));
        assert_eq!(syscall_name(69), Some("sbrk"));
        assert_eq!(syscall_name(78), Some("mincore"));
        assert_eq!(syscall_name(90), Some("dup2"));
        // Darwin 27 slots, not in the xnu-8796 master file.
        assert_eq!(syscall_name(148), Some("pipe2"));
        assert_eq!(syscall_name(149), Some("dup3"));
        assert_eq!(syscall_name(95), Some("fsync"));
        assert_eq!(syscall_name(188), Some("stat"));
        assert_eq!(syscall_name(189), Some("fstat"));
        assert_eq!(syscall_name(199), Some("lseek"));
        assert_eq!(syscall_name(200), Some("truncate"));
        assert_eq!(syscall_name(201), Some("ftruncate"));
        // Milestone 51: the round 3 file syscalls, checked
        // against the same master file.
        assert_eq!(syscall_name(120), Some("readv"));
        assert_eq!(syscall_name(121), Some("writev"));
        assert_eq!(syscall_name(344), Some("getdirentries64"));
        assert_eq!(syscall_name(463), Some("openat"));
        assert_eq!(syscall_name(469), Some("fstatat"));
        // Milestone 56: the event syscalls, checked against the
        // same master file.
        assert_eq!(syscall_name(93), Some("select"));
        assert_eq!(syscall_name(230), Some("poll"));
        assert_eq!(syscall_name(362), Some("kqueue"));
        assert_eq!(syscall_name(363), Some("kevent"));
        assert_eq!(syscall_name(369), Some("kevent64"));
        assert_eq!(syscall_name(394), Some("pselect"));
        // 87 is the old gethostname and 117 is getrusage in the
        // master file, not poll and select. The Milestone 73
        // batch records 117 as getrusage.
        assert_eq!(syscall_name(87), None);
        assert_eq!(syscall_name(117), Some("getrusage"));
        // The old slots are not the live calls: 38 is
        // sys_crossarch_trap, and 62, 129, 130, 19 are enosys.
        assert_eq!(syscall_name(38), None);
        assert_eq!(syscall_name(62), None);
        assert_eq!(syscall_name(19), None);
        assert_eq!(syscall_name(129), None);
        assert_eq!(syscall_name(130), None);
        // The old wrong numbers are not thread calls: 100 is
        // getpriority and 104 is bind in the master file, and
        // the round 4 table now records them as such.
        assert_eq!(syscall_name(100), Some("getpriority"));
        assert_eq!(syscall_name(104), Some("bind"));
        // Milestone 60: the round 4 entries, checked against
        // the same master file.
        assert_eq!(syscall_name(2), Some("fork"));
        assert_eq!(syscall_name(9), Some("link"));
        assert_eq!(syscall_name(10), Some("unlink"));
        assert_eq!(syscall_name(12), Some("chdir"));
        assert_eq!(syscall_name(24), Some("getuid"));
        assert_eq!(syscall_name(25), Some("geteuid"));
        assert_eq!(syscall_name(26), Some("ptrace"));
        assert_eq!(syscall_name(27), Some("recvmsg"));
        assert_eq!(syscall_name(30), Some("accept"));
        assert_eq!(syscall_name(33), Some("access"));
        assert_eq!(syscall_name(39), Some("getppid"));
        assert_eq!(syscall_name(43), Some("getegid"));
        assert_eq!(syscall_name(47), Some("getgid"));
        assert_eq!(syscall_name(54), Some("ioctl"));
        assert_eq!(syscall_name(59), Some("execve"));
        assert_eq!(syscall_name(79), Some("getgroups"));
        assert_eq!(syscall_name(92), Some("fcntl"));
        assert_eq!(syscall_name(97), Some("socket"));
        assert_eq!(syscall_name(98), Some("connect"));
        assert_eq!(syscall_name(106), Some("listen"));
        assert_eq!(syscall_name(128), Some("rename"));
        assert_eq!(syscall_name(135), Some("socketpair"));
        assert_eq!(syscall_name(136), Some("mkdir"));
        assert_eq!(syscall_name(137), Some("rmdir"));
        assert_eq!(syscall_name(153), Some("pread"));
        // Milestone 73: the process/file batch, checked against
        // the same master file.
        assert_eq!(syscall_name(34), Some("chflags"));
        assert_eq!(syscall_name(36), Some("sync"));
        assert_eq!(syscall_name(154), Some("pwrite"));
        assert_eq!(syscall_name(157), Some("statfs"));
        assert_eq!(syscall_name(190), Some("lstat"));
        assert_eq!(syscall_name(194), Some("getrlimit"));
        assert_eq!(syscall_name(234), Some("getxattr"));
        assert_eq!(syscall_name(244), Some("posix_spawn"));
        assert_eq!(syscall_name(310), Some("getsid"));
        assert_eq!(syscall_name(465), Some("renameat"));
        assert_eq!(syscall_name(500), Some("getentropy"));
        assert_eq!(syscall_name(540), Some("preadv"));
        assert_eq!(syscall_name(551), Some("freadlink"));
        assert_eq!(syscall_name(9999), None);
        // The table is sorted by number, as in the master file.
        let numbers: Vec<u32> =
            SYSCALL_TABLE.iter().map(|(n, _)| *n).collect();
        let mut sorted = numbers.clone();
        sorted.sort_unstable();
        assert_eq!(numbers, sorted);
    }

    #[test]
    fn mach_trap_numbers_match_syscall_sw() {
        // Spot-checked against the mach_trap_table order in
        // osfmk/kern/syscall_sw.c, rel/xnu-8796: the trap number
        // is the negative of the table index.
        assert_eq!(mach_trap_name(-10), Some("mach_vm_allocate"));
        assert_eq!(mach_trap_name(-26), Some("mach_reply_port"));
        assert_eq!(mach_trap_name(-27), Some("thread_self_trap"));
        assert_eq!(mach_trap_name(-28), Some("task_self_trap"));
        assert_eq!(mach_trap_name(-29), Some("host_self_trap"));
        assert_eq!(mach_trap_name(-31), Some("mach_msg_trap"));
        assert_eq!(mach_trap_name(-32), Some("mach_msg_overwrite_trap"));
        assert_eq!(mach_trap_name(-36), Some("semaphore_wait_trap"));
        // Milestone 51: the port traps round 2, checked against
        // the mach_trap_table order in syscall_sw.c.
        assert_eq!(mach_trap_name(-19), Some("mach_port_mod_refs"));
        assert_eq!(mach_trap_name(-20), Some("mach_port_move_member"));
        assert_eq!(mach_trap_name(-21), Some("mach_port_insert_right"));
        assert_eq!(mach_trap_name(-22), Some("mach_port_insert_member"));
        assert_eq!(mach_trap_name(-23), Some("mach_port_extract_member"));
        assert_eq!(mach_trap_name(-24), Some("mach_port_construct"));
        assert_eq!(mach_trap_name(-25), Some("mach_port_destruct"));
        assert_eq!(mach_trap_name(-40), Some("mach_port_get_attributes"));
        assert_eq!(
            mach_trap_name(-77),
            Some("mach_port_request_notification")
        );
        // extract_right, destroy, and set_attributes are MIG
        // routines, not traps: no trap number exists for them.
        assert_eq!(mach_trap_name(0), None);
        assert_eq!(mach_trap_name(-99), None);
    }

    #[test]
    fn encoders_match_the_assembler() {
        // Values checked against the NDK clang's output for the
        // same instructions.
        assert_eq!(enc_movz(0, 42), 0xd280_0540);
        assert_eq!(enc_movz(0, 1), 0xd280_0020);
        assert_eq!(enc_ldr_literal(9, 84), 0x5800_02a9);
        assert_eq!(enc_ldr_literal(0, 16), 0x5800_0080);
        assert_eq!(enc_str_u64(16, 9, 8), 0xf900_0530);
        assert_eq!(enc_str_u64(0, 9, 0x10), 0xf900_0920);
        assert_eq!(enc_str_u64(1, 9, 0x18), 0xf900_0d21);
        assert_eq!(enc_str_u64(2, 9, 0x20), 0xf900_1122);
        assert_eq!(enc_str_u64(3, 9, 0x28), 0xf900_1523);
        assert_eq!(enc_str_u64(4, 9, 0x30), 0xf900_1924);
        assert_eq!(enc_str_u64(5, 9, 0x38), 0xf900_1d25);
        assert_eq!(enc_stp_x(19, 20, 9, 0x40), 0xa904_5133);
        assert_eq!(enc_stp_x(21, 22, 9, 0x50), 0xa905_5935);
        assert_eq!(enc_stp_x(23, 24, 9, 0x60), 0xa906_6137);
        assert_eq!(enc_stp_x(25, 26, 9, 0x70), 0xa907_6939);
        assert_eq!(enc_stp_x(27, 28, 9, 0x80), 0xa908_713b);
        assert_eq!(enc_str_u64(29, 9, 0x90), 0xf900_493d);
        assert_eq!(enc_str_u64(30, 9, 0x98), 0xf900_4d3e);
        assert_eq!(enc_mov_sp(10), 0x9100_03ea);
        assert_eq!(enc_str_u64(10, 9, 0xa0), 0xf900_512a);
        assert_eq!(enc_str_u64(0, 9, 0), 0xf900_0120);
        assert_eq!(enc_ret(), 0xd65f_03c0);
        assert_eq!(enc_push_lr(), 0xf81f_0ffe);
        assert_eq!(enc_pop_lr(), 0xf841_07fe);
        assert_eq!(enc_cmp_rr(0, 9), 0xeb09_001f);
        assert_eq!(enc_b_cond(1, 12), 0x5400_0061);
        assert_eq!(enc_blr(17), 0xd63f_0220);
        assert_eq!(enc_add_imm(0, 0, 41), 0x9100_a400);
        assert_eq!(enc_mov_reg(0, 19), 0xaa13_03e0);
        assert_eq!(enc_mov_reg(19, 0), 0xaa00_03f3);
        assert_eq!(enc_mov_reg(20, 0), 0xaa00_03f4);
        assert_eq!(enc_add_rr(0, 20, 21), 0x8b15_0280);
        assert_eq!(enc_add_rr(0, 0, 1), 0x8b01_0000);
    }

    #[test]
    fn stub_bytes_match_the_expected_words() {
        let gate = 0x1122_3344_5566_7788u64;
        let stub = emit_syscall_stub(gate);
        assert_eq!(stub.len(), SYSCALL_STUB_SIZE);
        let words: Vec<u32> = stub
            .chunks_exact(4)
            .map(|c| u32::from_le_bytes(c.try_into().unwrap()))
            .collect();
        assert_eq!(
            words[0..21],
            [
                0x5800_02a9, 0xf900_0530, 0xf900_0920, 0xf900_0d21, 0xf900_1122,
                0xf900_1523, 0xf900_1924, 0xf900_1d25, 0xa904_5133, 0xa905_5935,
                0xa906_6137, 0xa907_6939, 0xa908_713b, 0xf900_493d, 0xf900_4d3e,
                0x9100_03ea, 0xf900_512a, 0xd280_0020, 0xf900_0120, 0x5800_0080,
                0xd65f_03c0,
            ]
        );
        assert_eq!(
            u64::from_le_bytes(stub[84..92].try_into().unwrap()),
            gate
        );
        assert_eq!(
            u64::from_le_bytes(stub[92..100].try_into().unwrap()),
            SYSCALL_SENTINEL
        );
        assert_eq!(SYSCALL_SENTINEL.to_le_bytes(), *b"SYSCALL!");
    }

    #[test]
    fn write_to_fd1_is_captured_and_fd3_writes_to_files() {
        use super::super::{SYS_MMAP, SYS_WRITE, VM_PROT_READ, VM_PROT_WRITE};
        use super::super::{MAP_ANON, MAP_PRIVATE};
        let mut layer = DarwinLayer::new();
        let addr = layer
            .syscall(
                SYS_MMAP,
                &[
                    0,
                    0x1000,
                    (VM_PROT_READ | VM_PROT_WRITE) as u64,
                    (MAP_PRIVATE | MAP_ANON) as u64,
                    u64::MAX,
                    0,
                ],
            )
            .unwrap();
        let text = b"hello";
        unsafe {
            std::ptr::copy_nonoverlapping(text.as_ptr(), addr as *mut u8, 5);
        }
        let written = layer
            .syscall(SYS_WRITE, &[1, addr, 5])
            .unwrap();
        assert_eq!(written, 5);
        assert_eq!(layer.stdout_captured(), b"hello");
        let written = layer
            .syscall(SYS_WRITE, &[2, addr, 5])
            .unwrap();
        assert_eq!(written, 5);
        assert_eq!(layer.stderr_captured(), b"hello");
        assert!(matches!(
            layer.syscall(SYS_WRITE, &[3, addr, 5]),
            Err(DarwinError::InvalidArgument { call, .. }) if call == "unknown guest fd"
        ));
        // Milestone 46: write to an opened file descriptor goes
        // through the file table instead of being NotImplemented.
        layer.add_guest_file("/out.txt", b"");
        unsafe {
            std::ptr::copy_nonoverlapping(b"/out.txt\0".as_ptr(), (addr + 16) as *mut u8, 9);
        }
        let fd = layer.open(addr + 16, 1, 0).unwrap();
        let written = layer.syscall(SYS_WRITE, &[fd as u64, addr, 5]).unwrap();
        assert_eq!(written, 5);
        assert_eq!(layer.guest_file("/out.txt").unwrap(), b"hello");
        assert!(matches!(
            layer.syscall(SYS_WRITE, &[1, 0xdead, 5]),
            Err(DarwinError::InvalidArgument { .. })
        ));
    }
}

/// Integration proof. AArch64 only: the trampoline is compiled
/// out on x86_64. Guest code writes "21" to fd 1 and calls
/// getpid through the syscall stub, and returns the guest pid.
#[cfg(all(test, target_arch = "aarch64"))]
mod integration {
    use super::super::{
        DarwinLayer, GUEST_PID, MAP_ANON, MAP_PRIVATE, SYS_MMAP,
        VM_PROT_READ, VM_PROT_WRITE,
    };
    use super::*;
    use guest_memory::RealMapping;
    use native_executor::GuestState;

    /// Guest code builder: instructions plus a literal pool, the
    /// `ldr` immediates patched once the pool addresses are known.
    struct GuestCode {
        words: Vec<u32>,
        lits: Vec<(usize, u32, u64)>,
    }

    impl GuestCode {
        fn new() -> Self {
            Self {
                words: Vec::new(),
                lits: Vec::new(),
            }
        }

        fn emit(&mut self, word: u32) {
            self.words.push(word);
        }

        fn ldr(&mut self, reg: u32, value: u64) {
            let idx = self.words.len();
            self.words.push(enc_ldr_literal(reg, 0));
            self.lits.push((idx, reg, value));
        }

        /// Call the syscall stub, then check for the sentinel: on
        /// a match, restore x30 from the prologue save and return
        /// to the host; otherwise the bridge already re-entered
        /// with the result in x0 and execution falls through.
        /// The stub address rides in x17 so x16 keeps the
        /// syscall number.
        fn call_syscall(&mut self, stub_addr: u64) {
            self.ldr(17, stub_addr);
            self.emit(enc_blr(17));
            self.ldr(9, SYSCALL_SENTINEL);
            self.emit(enc_cmp_rr(0, 9));
            self.emit(enc_b_cond(1, 12));
            self.emit(enc_pop_lr());
            self.emit(enc_ret());
        }

        fn finish(mut self) -> Vec<u8> {
            while self.words.len() % 2 != 0 {
                self.words.push(0xd503_201f); // nop
            }
            let code_bytes = self.words.len() * 4;
            for (i, (idx, reg, _)) in self.lits.iter().enumerate() {
                let pool_off = code_bytes + i * 8;
                let rel = pool_off as i32 - (*idx as i32) * 4;
                self.words[*idx] = enc_ldr_literal(*reg, rel);
            }
            let mut bytes = Vec::new();
            for w in &self.words {
                bytes.extend_from_slice(&w.to_le_bytes());
            }
            for (_, _, value) in &self.lits {
                bytes.extend_from_slice(&value.to_le_bytes());
            }
            bytes
        }
    }

    #[test]
    fn guest_write_and_getpid_through_the_stub() {
        let mut bridge = SyscallBridge::new().unwrap();
        let stub_addr = bridge.stub_addr();
        let mut layer = DarwinLayer::new();
        // The "21" buffer must live in a mapping the layer owns,
        // or `write` refuses the address.
        let buf = layer
            .syscall(
                SYS_MMAP,
                &[
                    0,
                    0x1000,
                    (VM_PROT_READ | VM_PROT_WRITE) as u64,
                    (MAP_PRIVATE | MAP_ANON) as u64,
                    u64::MAX,
                    0,
                ],
            )
            .unwrap();
        unsafe {
            std::ptr::copy_nonoverlapping(b"21".as_ptr(), buf as *mut u8, 2);
        }
        let mut code = GuestCode::new();
        code.emit(enc_push_lr());
        // write(1, buf, 2)
        code.emit(enc_movz(0, 1));
        code.ldr(1, buf);
        code.emit(enc_movz(2, 2));
        code.emit(enc_movz(16, 4));
        code.call_syscall(stub_addr);
        // getpid()
        code.emit(enc_movz(16, 20));
        code.call_syscall(stub_addr);
        code.emit(enc_pop_lr());
        code.emit(enc_ret());
        let bytes = code.finish();
        let exec = RealMapping::new_exec(&bytes).unwrap();
        let code_base = exec.as_ptr() as u64;
        let stack = RealMapping::new_stack(64 * 1024).unwrap();
        let top = stack.as_ptr() as u64 + stack.len() as u64;
        let entry = GuestState {
            regs: [0; 31],
            sp: top,
            pc: code_base,
            tpidrro_el0: 0,
            vregs: [0; 8],
        };
        let ret = bridge.run(&mut layer, entry).unwrap();
        assert_eq!(ret, GUEST_PID as u64);
        assert_eq!(bridge.calls(), 2);
        assert_eq!(layer.stdout_captured(), b"21");
        assert!(bridge.last_error().is_none());
    }

    /// Milestone 46: the guest opens one registered file 21
    /// times through the stub, reads 21 bytes from the last
    /// descriptor, closes it, grows the heap break by 21 pages
    /// with `sbrk`, and returns bytes read plus pages: 42.
    #[test]
    fn guest_open_read_close_sbrk_through_the_stub() {
        let mut bridge = SyscallBridge::new().unwrap();
        let stub_addr = bridge.stub_addr();
        let mut layer = DarwinLayer::new();
        layer.add_guest_file("/test.txt", b"123456789012345678901");
        // Path and read buffers in mappings the layer owns.
        let mmap_args = [
            0,
            0x1000,
            (VM_PROT_READ | VM_PROT_WRITE) as u64,
            (MAP_PRIVATE | MAP_ANON) as u64,
            u64::MAX,
            0,
        ];
        let path_buf = layer.syscall(SYS_MMAP, &mmap_args).unwrap();
        let read_buf = layer.syscall(SYS_MMAP, &mmap_args).unwrap();
        unsafe {
            std::ptr::copy_nonoverlapping(
                b"/test.txt\0".as_ptr(),
                path_buf as *mut u8,
                10,
            );
        }
        let mut code = GuestCode::new();
        code.emit(enc_push_lr());
        // Open the file 21 times, closing all but the last.
        // The descriptor rides in x19, a callee-saved register
        // the bridge restores across syscalls.
        for i in 0..21 {
            code.ldr(0, path_buf);
            code.emit(enc_movz(1, 0)); // O_RDONLY
            code.emit(enc_movz(16, 5)); // SYS_OPEN
            code.call_syscall(stub_addr);
            code.emit(enc_mov_reg(19, 0));
            if i < 20 {
                code.emit(enc_mov_reg(0, 19));
                code.emit(enc_movz(16, 6)); // SYS_CLOSE
                code.call_syscall(stub_addr);
            }
        }
        // read(fd, buf, 21); keep the count in x20.
        code.emit(enc_mov_reg(0, 19));
        code.ldr(1, read_buf);
        code.emit(enc_movz(2, 21));
        code.emit(enc_movz(16, 3)); // SYS_READ
        code.call_syscall(stub_addr);
        code.emit(enc_mov_reg(20, 0));
        // close(fd)
        code.emit(enc_mov_reg(0, 19));
        code.emit(enc_movz(16, 6)); // SYS_CLOSE
        code.call_syscall(stub_addr);
        // sbrk(21 pages)
        code.ldr(0, 21 * 4096);
        code.emit(enc_movz(16, 69)); // SYS_SBRK
        code.call_syscall(stub_addr);
        // return bytes read + 21 pages.
        code.emit(enc_movz(21, 21));
        code.emit(enc_add_rr(0, 20, 21));
        code.emit(enc_pop_lr());
        code.emit(enc_ret());
        let bytes = code.finish();
        let exec = RealMapping::new_exec(&bytes).unwrap();
        let code_base = exec.as_ptr() as u64;
        let stack = RealMapping::new_stack(64 * 1024).unwrap();
        let top = stack.as_ptr() as u64 + stack.len() as u64;
        let entry = GuestState {
            regs: [0; 31],
            sp: top,
            pc: code_base,
            tpidrro_el0: 0,
            vregs: [0; 8],
        };
        let ret = bridge.run(&mut layer, entry).unwrap();
        assert_eq!(ret, 42);
        // 21 opens + 20 closes + 1 read + 1 close + 1 sbrk.
        assert_eq!(bridge.calls(), 44);
        unsafe {
            assert_eq!(
                std::slice::from_raw_parts(read_buf as *const u8, 21),
                b"123456789012345678901"
            );
        }
        assert_eq!(
            layer.heap_break(),
            guest_memory::HEAP_BASE + 21 * 4096
        );
        assert!(bridge.last_error().is_none());
    }
}
