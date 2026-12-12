//! Guest libSystem bridge: the C surface the Swift runtime
//! and guest Foundation bind against (malloc, pthread, file
//! IO, stdio, time, dlopen, dyld image APIs, dispatch extras,
//! math, CMTime). Indices continue the C_FN table after the
//! guest UIKit bridge (275-395) and the QuartzCore bridge (990-1019); libSystem sits between them at 396-989, with swift_once at 1023 past the QuartzCore table and the socket family at 1024-1053 (see guest_sockets).
//!
//! Honest limits: one guest thread (pthread_create returns
//! EAGAIN; cond waits return immediately), file IO is real
//! against the system image (read-only) and a per-launch
//! sandbox directory, sockets are real host sockets with
//! loopback-only listeners.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::rc::Rc;
use std::cell::{Cell, RefCell};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use objc_runtime::bridge::BridgeError;
use objc_runtime::direct::{BridgeCore, DirectGate};

use crate::hle_dispatch::HleState;

pub mod libsys_fn {
    pub const MALLOC: u32 = 396;
    pub const CALLOC: u32 = 397;
    pub const REALLOC: u32 = 398;
    pub const FREE: u32 = 399;
    pub const POSIX_MEMALIGN: u32 = 400;
    pub const ALIGNED_ALLOC: u32 = 401;
    pub const MALLOC_SIZE: u32 = 402;
    pub const MALLOC_GOOD_SIZE: u32 = 403;
    pub const VALLOC: u32 = 404;
    pub const MALLOC_DEFAULT_ZONE: u32 = 405;
    pub const MALLOC_ZONE_MALLOC: u32 = 406;
    pub const MALLOC_ZONE_CALLOC: u32 = 407;
    pub const MALLOC_ZONE_REALLOC: u32 = 408;
    pub const MALLOC_ZONE_FREE: u32 = 409;
    pub const ERROR_FN: u32 = 410;
    pub const WRITE: u32 = 411;
    pub const READ: u32 = 412;
    pub const OPEN: u32 = 413;
    pub const CLOSE: u32 = 414;
    pub const LSEEK: u32 = 415;
    pub const FSTAT: u32 = 416;
    pub const STAT: u32 = 417;
    pub const LSTAT: u32 = 418;
    pub const ACCESS: u32 = 419;
    pub const FTRUNCATE: u32 = 420;
    pub const TRUNCATE: u32 = 421;
    pub const UNLINK: u32 = 422;
    pub const RENAME: u32 = 423;
    pub const MKDIR: u32 = 424;
    pub const RMDIR: u32 = 425;
    pub const GETCWD: u32 = 426;
    pub const CHDIR: u32 = 427;
    pub const REALPATH: u32 = 428;
    pub const PREAD: u32 = 429;
    pub const PWRITE: u32 = 430;
    pub const FCNTL: u32 = 431;
    pub const IOCTL: u32 = 432;
    pub const DUP: u32 = 433;
    pub const DUP2: u32 = 434;
    pub const PIPE: u32 = 435;
    pub const ISATTY: u32 = 436;
    pub const FSYNC: u32 = 437;
    pub const OPENDIR: u32 = 438;
    pub const READDIR: u32 = 439;
    pub const CLOSEDIR: u32 = 440;
    pub const READLINK: u32 = 441;
    pub const SYMLINK: u32 = 442;
    pub const LINK: u32 = 443;
    pub const CHMOD: u32 = 444;
    pub const FCHMOD: u32 = 445;
    pub const FLOCK: u32 = 446;
    pub const MMAP: u32 = 447;
    pub const MUNMAP: u32 = 448;
    pub const MPROTECT: u32 = 449;
    pub const MSYNC: u32 = 450;
    pub const GETENV: u32 = 451;
    pub const SETENV: u32 = 452;
    pub const UNSETENV: u32 = 453;
    pub const NS_GET_ENVIRON: u32 = 454;
    pub const GETPROGNAME: u32 = 455;
    pub const SETPROGNAME: u32 = 456;
    pub const ABORT: u32 = 457;
    pub const EXIT: u32 = 458;
    pub const _EXIT: u32 = 459;
    pub const ATEXIT: u32 = 460;
    pub const CXA_ATEXIT: u32 = 461;
    pub const CXA_FINALIZE: u32 = 462;
    pub const CXA_GUARD_ACQUIRE: u32 = 463;
    pub const CXA_GUARD_RELEASE: u32 = 464;
    pub const CXA_GUARD_ABORT: u32 = 465;
    pub const CXA_THROW: u32 = 466;
    pub const CLOCK_GETTIME: u32 = 467;
    pub const CLOCK_GETRES: u32 = 468;
    pub const GETTIMEOFDAY: u32 = 469;
    pub const TIME: u32 = 470;
    pub const MACH_ABSOLUTE_TIME: u32 = 471;
    pub const MACH_TIMEBASE_INFO: u32 = 472;
    pub const NANOSLEEP: u32 = 473;
    pub const USLEEP: u32 = 474;
    pub const SLEEP: u32 = 475;
    pub const ARC4RANDOM: u32 = 476;
    pub const ARC4RANDOM_BUF: u32 = 477;
    pub const GETENTROPY: u32 = 478;
    pub const SYSCONF: u32 = 479;
    pub const GETPAGESIZE: u32 = 480;
    pub const GETPID: u32 = 481;
    pub const GETPPID: u32 = 482;
    pub const GETUID: u32 = 483;
    pub const GETEUID: u32 = 484;
    pub const GETGID: u32 = 485;
    pub const GETEGID: u32 = 486;
    pub const GETHOSTNAME: u32 = 487;
    pub const UNAME: u32 = 488;
    pub const SYSCTL: u32 = 489;
    pub const SYSCTLBYNAME: u32 = 490;
    pub const ISSETUGID: u32 = 491;
    pub const DLOPEN: u32 = 492;
    pub const DLSYM: u32 = 493;
    pub const DLCLOSE: u32 = 494;
    pub const DLERROR: u32 = 495;
    pub const DLADDR: u32 = 496;
    pub const PTHREAD_SELF: u32 = 497;
    pub const PTHREAD_EQUAL: u32 = 498;
    pub const PTHREAD_KEY_CREATE: u32 = 499;
    pub const PTHREAD_KEY_DELETE: u32 = 500;
    pub const PTHREAD_GETSPECIFIC: u32 = 501;
    pub const PTHREAD_SETSPECIFIC: u32 = 502;
    pub const PTHREAD_KEY_INIT_NP: u32 = 503;
    pub const PTHREAD_ONCE: u32 = 504;
    pub const PTHREAD_MUTEX_INIT: u32 = 505;
    pub const PTHREAD_MUTEX_LOCK: u32 = 506;
    pub const PTHREAD_MUTEX_UNLOCK: u32 = 507;
    pub const PTHREAD_MUTEX_TRYLOCK: u32 = 508;
    pub const PTHREAD_MUTEX_DESTROY: u32 = 509;
    pub const PTHREAD_RWLOCK_INIT: u32 = 510;
    pub const PTHREAD_RWLOCK_RDLOCK: u32 = 511;
    pub const PTHREAD_RWLOCK_WRLOCK: u32 = 512;
    pub const PTHREAD_RWLOCK_UNLOCK: u32 = 513;
    pub const PTHREAD_RWLOCK_DESTROY: u32 = 514;
    pub const PTHREAD_COND_INIT: u32 = 515;
    pub const PTHREAD_COND_WAIT: u32 = 516;
    pub const PTHREAD_COND_TIMEDWAIT: u32 = 517;
    pub const PTHREAD_COND_SIGNAL: u32 = 518;
    pub const PTHREAD_COND_BROADCAST: u32 = 519;
    pub const PTHREAD_COND_DESTROY: u32 = 520;
    pub const PTHREAD_CREATE: u32 = 521;
    pub const PTHREAD_JOIN: u32 = 522;
    pub const PTHREAD_DETACH: u32 = 523;
    pub const PTHREAD_EXIT: u32 = 524;
    pub const PTHREAD_MAIN_NP: u32 = 525;
    pub const PTHREAD_THREADID_NP: u32 = 526;
    pub const PTHREAD_GET_STACKADDR_NP: u32 = 527;
    pub const PTHREAD_GET_STACKSIZE_NP: u32 = 528;
    pub const PTHREAD_SETNAME_NP: u32 = 529;
    pub const PTHREAD_GETNAME_NP: u32 = 530;
    pub const PTHREAD_ATTR: u32 = 531;
    pub const SCHED_YIELD: u32 = 532;
    pub const OS_UNFAIR_LOCK_LOCK: u32 = 533;
    pub const OS_UNFAIR_LOCK_UNLOCK: u32 = 534;
    pub const OS_UNFAIR_LOCK_TRYLOCK: u32 = 535;
    pub const OS_UNFAIR_LOCK_ASSERT: u32 = 536;
    pub const DYLD_IMAGE_COUNT: u32 = 537;
    pub const DYLD_GET_IMAGE_NAME: u32 = 538;
    pub const DYLD_GET_IMAGE_HEADER: u32 = 539;
    pub const DYLD_GET_IMAGE_VMADDR_SLIDE: u32 = 540;
    pub const DYLD_REGISTER_ADD_IMAGE: u32 = 541;
    pub const DYLD_REGISTER_REMOVE_IMAGE: u32 = 542;
    pub const DYLD_GET_IMAGE_UUID: u32 = 543;
    pub const DYLD_GET_PROGRAM_SDK_VERSION: u32 = 544;
    pub const DYLD_GET_SDK_VERSION: u32 = 545;
    pub const DYLD_GET_MIN_OS_VERSION: u32 = 546;
    pub const DYLD_IMAGE_PATH_CONTAINING_ADDRESS: u32 = 547;
    pub const DYLD_FIND_UNWIND_SECTIONS: u32 = 548;
    pub const DYLD_IS_OBJC_CONSTANT: u32 = 549;
    pub const FWRITE: u32 = 550;
    pub const FREAD: u32 = 551;
    pub const FPUTS: u32 = 552;
    pub const FPUTC: u32 = 553;
    pub const PUTCHAR: u32 = 554;
    pub const PUTS: u32 = 555;
    pub const FFLUSH: u32 = 556;
    pub const FOPEN: u32 = 557;
    pub const FCLOSE: u32 = 558;
    pub const FSEEK: u32 = 559;
    pub const FTELL: u32 = 560;
    pub const REWIND: u32 = 561;
    pub const FGETS: u32 = 562;
    pub const FGETC: u32 = 563;
    pub const UNGETC: u32 = 564;
    pub const FEOF: u32 = 565;
    pub const FERROR: u32 = 566;
    pub const CLEARERR: u32 = 567;
    pub const FILENO: u32 = 568;
    pub const PRINTF: u32 = 569;
    pub const VPRINTF: u32 = 570;
    pub const FPRINTF: u32 = 571;
    pub const VFPRINTF: u32 = 572;
    pub const SPRINTF: u32 = 573;
    pub const VSPRINTF: u32 = 574;
    pub const SNPRINTF: u32 = 575;
    pub const VSNPRINTF: u32 = 576;
    pub const ASPRINTF: u32 = 577;
    pub const VASPRINTF: u32 = 578;
    pub const DPRINTF: u32 = 579;
    pub const VDPRINTF: u32 = 580;
    pub const STRCMP: u32 = 581;
    pub const STRNCMP: u32 = 582;
    pub const STRCHR: u32 = 583;
    pub const STRRCHR: u32 = 584;
    pub const STRSTR: u32 = 585;
    pub const STRCPY: u32 = 586;
    pub const STRNCPY: u32 = 587;
    pub const STRCAT: u32 = 588;
    pub const STRNCAT: u32 = 589;
    pub const STRDUP: u32 = 590;
    pub const STRNDUP: u32 = 591;
    pub const STRLEN: u32 = 592;
    pub const MEMCHR: u32 = 593;
    pub const MEMCPY: u32 = 594;
    pub const MEMMOVE: u32 = 595;
    pub const MEMSET: u32 = 596;
    pub const MEMCMP: u32 = 597;
    pub const BZERO: u32 = 598;
    pub const STRERROR: u32 = 599;
    pub const STRERROR_R: u32 = 600;
    pub const STRTOL: u32 = 601;
    pub const STRTOLL: u32 = 602;
    pub const STRTOUL: u32 = 603;
    pub const STRTOD: u32 = 604;
    pub const ATOI: u32 = 605;
    pub const QSORT: u32 = 606;
    pub const BSEARCH: u32 = 607;
    pub const BLOCK_COPY: u32 = 608;
    pub const BLOCK_RELEASE: u32 = 609;
    pub const DISPATCH_APPLY: u32 = 610;
    pub const DISPATCH_BARRIER: u32 = 611;
    pub const DISPATCH_DATA_CREATE: u32 = 612;
    pub const DISPATCH_DATA_GET_SIZE: u32 = 613;
    pub const DISPATCH_DATA_COPY_REGION: u32 = 614;
    pub const DISPATCH_DATA_CREATE_CONCAT: u32 = 615;
    pub const DISPATCH_DATA_CREATE_MAP: u32 = 616;
    pub const DISPATCH_DATA_APPLY: u32 = 617;
    pub const DISPATCH_DATA_CREATE_SUBRANGE: u32 = 618;
    pub const DISPATCH_DATA_DESTRUCTOR_FREE: u32 = 619;
    pub const DISPATCH_DATA_DESTRUCTOR_MUNMAP: u32 = 620;
    pub const DISPATCH_IO_CREATE: u32 = 621;
    pub const DISPATCH_IO_CREATE_WITH_PATH: u32 = 622;
    pub const DISPATCH_IO_READ: u32 = 623;
    pub const DISPATCH_IO_WRITE: u32 = 624;
    pub const DISPATCH_IO_CLOSE: u32 = 625;
    pub const DISPATCH_IO_SET: u32 = 626;
    pub const DISPATCH_READ: u32 = 627;
    pub const DISPATCH_WRITE: u32 = 628;
    pub const DISPATCH_SOURCE_CREATE: u32 = 629;
    pub const DISPATCH_SOURCE_SET_EVENT_HANDLER: u32 = 630;
    pub const DISPATCH_SOURCE_SET_CANCEL_HANDLER: u32 = 631;
    pub const DISPATCH_SOURCE_SET_REGISTRATION_HANDLER: u32 = 632;
    pub const DISPATCH_SOURCE_SET_TIMER: u32 = 633;
    pub const DISPATCH_SOURCE_CANCEL: u32 = 634;
    pub const DISPATCH_SOURCE_GET_DATA: u32 = 635;
    pub const DISPATCH_SOURCE_GET_HANDLE: u32 = 636;
    pub const DISPATCH_SOURCE_GET_MASK: u32 = 637;
    pub const DISPATCH_SOURCE_TESTCANCEL: u32 = 638;
    pub const DISPATCH_RESUME: u32 = 639;
    pub const DISPATCH_SUSPEND: u32 = 640;
    pub const DISPATCH_SEMAPHORE_CREATE: u32 = 641;
    pub const DISPATCH_SEMAPHORE_SIGNAL: u32 = 642;
    pub const DISPATCH_SEMAPHORE_WAIT: u32 = 643;
    pub const DISPATCH_GROUP_ASYNC: u32 = 644;
    pub const DISPATCH_GROUP_WAIT: u32 = 645;
    pub const DISPATCH_QUEUE_GET_LABEL: u32 = 646;
    pub const DISPATCH_QUEUE_SET_SPECIFIC: u32 = 647;
    pub const DISPATCH_QUEUE_GET_SPECIFIC: u32 = 648;
    pub const DISPATCH_GET_SPECIFIC: u32 = 649;
    pub const DISPATCH_SET_TARGET_QUEUE: u32 = 650;
    pub const DISPATCH_WALLTIME: u32 = 651;
    pub const DISPATCH_SET_FINALIZER: u32 = 652;
    pub const CMTIME_MAKE: u32 = 653;
    pub const CMTIME_MAKE_WITH_SECONDS: u32 = 654;
    pub const CMTIME_GET_SECONDS: u32 = 655;
    pub const CMTIME_ADD: u32 = 656;
    pub const CMTIME_SUBTRACT: u32 = 657;
    pub const CMTIME_COMPARE: u32 = 658;
    pub const CMTIME_CONVERT_SCALE: u32 = 659;
    pub const CMTIME_MAKE_FROM_DICTIONARY: u32 = 660;
    pub const CMTIME_RANGE_CONTAINS_TIME: u32 = 661;
    pub const CMTIME_RANGE_CONTAINS_RANGE: u32 = 662;
    pub const CMTIME_RANGE_EQUAL: u32 = 663;
    pub const CMTIME_RANGE_FROM_TIME_TO_TIME: u32 = 664;
    pub const CMTIME_RANGE_GET_END: u32 = 665;
    pub const CMTIME_RANGE_GET_INTERSECTION: u32 = 666;
    pub const CMTIME_RANGE_GET_UNION: u32 = 667;
    // Darwin 27 additions (round 22), in the free slots
    // before the math kinds so no existing index moves.
    // 668 is the XPC bridge gate (guest_xpc::XPC_BRIDGE),
    // which call_c_fn checks before this table.
    pub const PIPE2: u32 = 669;
    pub const DUP3: u32 = 670;
    // setattrlist family (round 21) sits past MATH_BASE:
    // 668 is the XPC gate and 669/670 are pipe2/dup3, so
    // the original 668-670 assignment collided.
    pub const SETATTRLIST: u32 = 719;
    pub const FSETATTRLIST: u32 = 720;
    pub const SETATTRLISTAT: u32 = 721;
    pub const MATH_BASE: u32 = 718;
    pub const SINCOS_STRET: u32 = 672;
    pub const SINCOSF_STRET: u32 = 673;
    pub const INVERT_D2: u32 = 674;
    pub const INVERT_D3: u32 = 675;
    pub const INVERT_D4: u32 = 676;
    pub const INVERT_F2: u32 = 677;
    pub const INVERT_F3: u32 = 678;
    pub const INVERT_F4: u32 = 679;
    pub const CHKSTK: u32 = 680;
    pub const MEMSET_PATTERN16: u32 = 681;
    pub const GETADDRINFO: u32 = 682;
    pub const FREEADDRINFO: u32 = 683;
    pub const GETNAMEINFO: u32 = 684;
    pub const SEM_OPEN: u32 = 685;
    pub const SEM_CLOSE: u32 = 686;
    pub const SEM_WAIT: u32 = 687;
    pub const SEM_POST: u32 = 688;
    pub const SIGNAL: u32 = 689;
    pub const SIGACTION: u32 = 690;
    pub const RAISE: u32 = 691;
    pub const KILL: u32 = 692;
    pub const MACH_TASK_SELF: u32 = 693;
    pub const MACH_THREAD_SELF: u32 = 694;
    pub const VM_ALLOCATE: u32 = 695;
    pub const VM_DEALLOCATE: u32 = 696;
    pub const VM_PROTECT: u32 = 697;
    pub const OS_LOG: u32 = 698;
    pub const OS_LOG_CREATE: u32 = 699;
    pub const BACKTRACE: u32 = 700;
    pub const NS_GET_ARGV: u32 = 701;
    pub const NS_GET_ARGC: u32 = 702;
    pub const NS_GET_MACH_EXECUTE_HEADER: u32 = 703;
    pub const GETRUSAGE: u32 = 704;
    pub const CF_RETAIN: u32 = 705;
    pub const CF_RELEASE: u32 = 706;
    pub const CF_AUTORELEASE: u32 = 707;
    pub const ATOF: u32 = 708;
    pub const DISPATCH_SOURCE_MERGE_DATA: u32 = 709;
    pub const GETSECTIONDATA: u32 = 710;
    pub const GETSECTDATA: u32 = 711;
    pub const GETSECTIONBYNAME: u32 = 712;
    pub const GETSEGMENTDATA: u32 = 713;
    pub const GETSEGDATA: u32 = 714;
    pub const GETSECTBYNAMEFROMHEADER: u32 = 715;
    pub const GETSEGMENTBYNAMEFROMHEADER: u32 = 716;
    pub const DISPATCH_ONCE_F: u32 = 717;
    // Second range (820+): census-driven additions after the
    // math kinds (660..818).
    pub const DISPATCH_ASYNC_F: u32 = 878;
    pub const DISPATCH_SYNC_F: u32 = 879;
    pub const DISPATCH_AFTER_F: u32 = 880;
    pub const DISPATCH_GROUP_ASYNC_F: u32 = 881;
    pub const DISPATCH_ACTIVATE: u32 = 882;
    pub const DISPATCH_RELEASE: u32 = 883;
    pub const DISPATCH_SET_CONTEXT: u32 = 884;
    pub const DISPATCH_GET_CONTEXT: u32 = 885;
    pub const DISPATCH_SOURCE_SET_EVENT_HANDLER_F: u32 = 886;
    pub const OS_LOG_IMPL: u32 = 887;
    pub const OS_LOG_TYPE_ENABLED: u32 = 888;
    pub const OS_SIGNPOST: u32 = 889;
    pub const UUID_GENERATE: u32 = 890;
    pub const UUID_CLEAR: u32 = 891;
    pub const UUID_COMPARE: u32 = 892;
    pub const UUID_COPY: u32 = 893;
    pub const UUID_IS_NULL: u32 = 894;
    pub const UUID_PARSE: u32 = 895;
    pub const UUID_UNPARSE: u32 = 896;
    pub const GMTIME: u32 = 897;
    pub const LOCALTIME: u32 = 898;
    pub const MKTIME: u32 = 899;
    pub const STRFTIME: u32 = 900;
    pub const TZSET: u32 = 901;
    pub const TOUPPER: u32 = 902;
    pub const TOLOWER: u32 = 903;
    pub const MEMCPY_CHK: u32 = 904;
    pub const MEMMOVE_CHK: u32 = 905;
    pub const MEMSET_CHK: u32 = 906;
    pub const STRCAT_CHK: u32 = 907;
    pub const STRLCAT_CHK: u32 = 908;
    pub const STRLCPY: u32 = 909;
    pub const STRLCAT: u32 = 910;
    pub const STRNLEN: u32 = 911;
    pub const STRSPN: u32 = 912;
    pub const STRCSPN: u32 = 913;
    pub const STRNCASECMP: u32 = 914;
    pub const STRTOD_L: u32 = 915;
    pub const SSCANF: u32 = 916;
    pub const GETLINE: u32 = 917;
    pub const NS_GET_EXECUTABLE_PATH: u32 = 918;
    pub const CONFSTR: u32 = 919;
    pub const SYSDIR_ENUM: u32 = 920;
    pub const ENOSYS_FAIL: u32 = 921;
    pub const FTS_OPEN: u32 = 922;
    pub const NOOP_ZERO: u32 = 923;
    pub const GETPWNAM_R: u32 = 924;
    pub const GETPWUID_R: u32 = 925;
    pub const GETGRNAM_R: u32 = 926;
    pub const GETGRGID_R: u32 = 927;
    pub const MBRTWC: u32 = 928;
    pub const MBSTOWCS: u32 = 929;
    pub const WCRTOMB: u32 = 930;
    pub const WCSTOMBS: u32 = 931;
    pub const SETLOCALE: u32 = 932;
    pub const USELOCALE: u32 = 933;
    pub const NL_LANGINFO: u32 = 934;
    pub const MASKRUNE: u32 = 935;
    pub const MB_CUR_MAX: u32 = 936;
    pub const RANDOM_FN: u32 = 937;
    pub const DIV_FN: u32 = 938;
    pub const QOS_CLASS_SELF: u32 = 939;
    pub const PTHREAD_GETUGID_NP: u32 = 940;
    pub const VM_COPY: u32 = 941;
    pub const MALLOC_CREATE_ZONE: u32 = 942;
    pub const MALLOC_ZONE_FROM_PTR: u32 = 943;
    pub const STATFS: u32 = 944;
    pub const FSTATFS: u32 = 945;
    pub const UTIMES: u32 = 946;
    pub const CF_EQUAL: u32 = 947;
    pub const CF_HASH: u32 = 948;
    pub const CG_TRANSFORM_EQUAL: u32 = 949;
    pub const CG_COLORSPACE_CREATE_WITH_NAME: u32 = 950;
    pub const CG_RETURN_ARG0: u32 = 951;
    pub const CG_ZERO: u32 = 952;
    pub const CG_MAKE_WITH_DICT: u32 = 953;
    pub const CXX_NEW: u32 = 954;
    pub const CXX_NEW_ALIGN: u32 = 955;
    pub const CXX_DELETE: u32 = 956;
    pub const CXX_STRING_APPEND_CSTR: u32 = 957;
    pub const CXX_STRING_APPEND_CSTR_N: u32 = 958;
    pub const CXX_STRING_APPEND_NC: u32 = 959;
    pub const CXX_STRING_ASSIGN_CSTR: u32 = 960;
    pub const CXX_STRING_INSERT_CSTR: u32 = 961;
    pub const CXX_STRING_INSERT_CSTR_N: u32 = 962;
    pub const CXX_STRING_RESIZE: u32 = 963;
    pub const CXX_STRING_RESERVE: u32 = 964;
    pub const CXX_STRING_PUSH_BACK: u32 = 965;
    pub const CXX_STRING_ASSIGN: u32 = 966;
    pub const CXX_STRING_PLUS: u32 = 967;
    pub const CXX_STRING_CTOR_CSTR: u32 = 968;
    pub const CXX_MUTEX_LOCK: u32 = 969;
    pub const CXX_MUTEX_UNLOCK: u32 = 970;
    pub const CXX_COND_WAIT: u32 = 971;
    pub const CXX_HARDWARE_CONCURRENCY: u32 = 972;
    pub const CXX_TO_STRING: u32 = 973;
    pub const CXX_CALL_ONCE: u32 = 974;
    pub const CXX_NEXT_PRIME: u32 = 975;
    pub const CXA_ALLOCATE_EXCEPTION: u32 = 976;
    pub const CXA_FREE_EXCEPTION: u32 = 977;
    pub const CXA_BEGIN_CATCH: u32 = 978;
    pub const CXA_END_CATCH: u32 = 979;
    pub const CXA_DEMANGLE: u32 = 980;
    pub const DYNAMIC_CAST: u32 = 981;
    pub const GXX_PERSONALITY: u32 = 982;
    pub const TERMINATE: u32 = 983;
    pub const DIVTI3: u32 = 984;
    pub const MODTI3: u32 = 985;
    pub const UDIVTI3: u32 = 986;
    pub const UMODTI3: u32 = 987;
    pub const CXX_EXCEPTION_CTOR: u32 = 988;
    pub const WHAT_FN: u32 = 989;
    // 990-1019 belong to the QuartzCore bridge, which
    // dispatch checks first; swift_once sits past it so
    // the HLE path cannot misroute into a layer call.
    pub const SWIFT_ONCE: u32 = 1023;
    // Socket family (network-egress slice): real egress over
    // host sockets, loopback-only listeners, guest kqueue.
    pub const SOCKET: u32 = 1024;
    pub const CONNECT: u32 = 1025;
    pub const CONNECTX: u32 = 1026;
    pub const DISCONNECTX: u32 = 1027;
    pub const BIND: u32 = 1028;
    pub const LISTEN: u32 = 1029;
    pub const ACCEPT: u32 = 1030;
    pub const SEND: u32 = 1031;
    pub const RECV: u32 = 1032;
    pub const SENDTO: u32 = 1033;
    pub const RECVFROM: u32 = 1034;
    pub const SENDMSG: u32 = 1035;
    pub const RECVMSG: u32 = 1036;
    pub const SHUTDOWN: u32 = 1037;
    pub const GETSOCKNAME: u32 = 1038;
    pub const GETPEERNAME: u32 = 1039;
    pub const SETSOCKOPT: u32 = 1040;
    pub const GETSOCKOPT: u32 = 1041;
    pub const SOCKETPAIR: u32 = 1042;
    pub const KQUEUE: u32 = 1043;
    pub const KEVENT: u32 = 1044;
    pub const POLL: u32 = 1045;
    pub const SELECT: u32 = 1046;
    pub const SC_REACH_CREATE_NAME: u32 = 1047;
    pub const SC_REACH_CREATE_ADDR: u32 = 1048;
    pub const SC_REACH_GET_FLAGS: u32 = 1049;
    pub const SC_REACH_SET_CALLBACK: u32 = 1050;
    pub const SC_REACH_SCHEDULE: u32 = 1051;
    pub const SC_REACH_UNSCHEDULE: u32 = 1052;
    pub const GAI_STRERROR: u32 = 1053;
    pub const FIRST: u32 = 396;
    pub const LAST: u32 = 1053;
}

/// Map a libSystem symbol to its bridge index. Math
/// functions share four indices (double/float, one/two
/// arguments) and dispatch on the symbol through
/// `math_kind`; the index alone cannot name them, so math
/// symbols resolve through `math_fn_for_symbol` into a
/// packed (index, kind) the caller stores... C_FN stubs
/// carry only the index, so each math symbol gets its own
/// index in a second range.
pub fn libsys_fn_for_symbol(name: &str) -> Option<u32> {
    use libsys_fn as f;
    if let Some(kind) = math_kind(name) {
        return Some(f::MATH_BASE + kind);
    }
    Some(match name {
        "_malloc" => f::MALLOC,
        "_calloc" => f::CALLOC,
        "_realloc" => f::REALLOC,
        "_free" => f::FREE,
        "_posix_memalign" => f::POSIX_MEMALIGN,
        "_aligned_alloc" => f::ALIGNED_ALLOC,
        "_malloc_size" => f::MALLOC_SIZE,
        "_malloc_good_size" => f::MALLOC_GOOD_SIZE,
        "_valloc" => f::VALLOC,
        "_malloc_default_zone" => f::MALLOC_DEFAULT_ZONE,
        "_malloc_zone_malloc" => f::MALLOC_ZONE_MALLOC,
        "_malloc_zone_calloc" => f::MALLOC_ZONE_CALLOC,
        "_malloc_zone_realloc" => f::MALLOC_ZONE_REALLOC,
        "_malloc_zone_free" => f::MALLOC_ZONE_FREE,
        "___error" => f::ERROR_FN,
        "_write" => f::WRITE,
        "_read" => f::READ,
        "_open" => f::OPEN,
        "_close" => f::CLOSE,
        "_lseek" => f::LSEEK,
        "_fstat" => f::FSTAT,
        "_stat" => f::STAT,
        "_lstat" => f::LSTAT,
        "_access" => f::ACCESS,
        "_ftruncate" => f::FTRUNCATE,
        "_truncate" => f::TRUNCATE,
        "_unlink" => f::UNLINK,
        "_rename" => f::RENAME,
        "_mkdir" => f::MKDIR,
        "_rmdir" => f::RMDIR,
        "_getcwd" => f::GETCWD,
        "_chdir" => f::CHDIR,
        "_realpath" => f::REALPATH,
        "_pread" => f::PREAD,
        "_pwrite" => f::PWRITE,
        "_fcntl" => f::FCNTL,
        "_ioctl" => f::IOCTL,
        "_dup" => f::DUP,
        "_dup2" => f::DUP2,
        "_dup3" => f::DUP3,
        "_pipe" => f::PIPE,
        "_pipe2" => f::PIPE2,
        "_isatty" => f::ISATTY,
        "_fsync" => f::FSYNC,
        "_opendir" => f::OPENDIR,
        "_readdir" => f::READDIR,
        "_closedir" => f::CLOSEDIR,
        "_readlink" => f::READLINK,
        "_symlink" => f::SYMLINK,
        "_link" => f::LINK,
        "_chmod" => f::CHMOD,
        "_fchmod" => f::FCHMOD,
        "_flock" => f::FLOCK,
        "_mmap" => f::MMAP,
        "_munmap" => f::MUNMAP,
        "_mprotect" => f::MPROTECT,
        "_msync" => f::MSYNC,
        "_getenv" => f::GETENV,
        "_setenv" => f::SETENV,
        "_unsetenv" => f::UNSETENV,
        "__NSGetEnviron" | "___NSGetEnviron" => f::NS_GET_ENVIRON,
        "_getprogname" => f::GETPROGNAME,
        "_setprogname" => f::SETPROGNAME,
        "_abort" => f::ABORT,
        "_exit" => f::EXIT,
        "__exit" => f::EXIT,
        "__Exit" => f::_EXIT,
        "_atexit" => f::ATEXIT,
        "___cxa_atexit" => f::CXA_ATEXIT,
        "___cxa_finalize" => f::CXA_FINALIZE,
        "___cxa_guard_acquire" => f::CXA_GUARD_ACQUIRE,
        "___cxa_guard_release" => f::CXA_GUARD_RELEASE,
        "___cxa_guard_abort" => f::CXA_GUARD_ABORT,
        "___cxa_throw" => f::CXA_THROW,
        "_clock_gettime" => f::CLOCK_GETTIME,
        "_clock_getres" => f::CLOCK_GETRES,
        "_gettimeofday" => f::GETTIMEOFDAY,
        "_time" => f::TIME,
        "_mach_absolute_time" => f::MACH_ABSOLUTE_TIME,
        // No sleep model: continuous time (which counts
        // sleep on hardware) coincides with absolute time.
        "_mach_continuous_time" | "_mach_continuous_approximate_time"
        | "_mach_approximate_time" => f::MACH_ABSOLUTE_TIME,
        "_mach_timebase_info" => f::MACH_TIMEBASE_INFO,
        "_nanosleep" => f::NANOSLEEP,
        "_usleep" => f::USLEEP,
        "_sleep" => f::SLEEP,
        "_arc4random" => f::ARC4RANDOM,
        "_arc4random_buf" => f::ARC4RANDOM_BUF,
        "_getentropy" => f::GETENTROPY,
        "_sysconf" => f::SYSCONF,
        "_getpagesize" => f::GETPAGESIZE,
        "_getpid" => f::GETPID,
        "_getppid" => f::GETPPID,
        "_getuid" => f::GETUID,
        "_geteuid" => f::GETEUID,
        "_getgid" => f::GETGID,
        "_getegid" => f::GETEGID,
        "_gethostname" => f::GETHOSTNAME,
        "_uname" => f::UNAME,
        "_sysctl" => f::SYSCTL,
        "_sysctlbyname" => f::SYSCTLBYNAME,
        "_issetugid" => f::ISSETUGID,
        "_dlopen" => f::DLOPEN,
        "_dlsym" => f::DLSYM,
        "_dlclose" => f::DLCLOSE,
        "_dlerror" => f::DLERROR,
        "_dladdr" => f::DLADDR,
        "_pthread_self" => f::PTHREAD_SELF,
        "_pthread_equal" => f::PTHREAD_EQUAL,
        "_pthread_key_create" => f::PTHREAD_KEY_CREATE,
        "_pthread_key_delete" => f::PTHREAD_KEY_DELETE,
        "_pthread_getspecific" => f::PTHREAD_GETSPECIFIC,
        "_pthread_setspecific" => f::PTHREAD_SETSPECIFIC,
        "_pthread_key_init_np" | "___pthread_key_init_np" => f::PTHREAD_KEY_INIT_NP,
        "_pthread_once" => f::PTHREAD_ONCE,
        "_pthread_mutex_init" => f::PTHREAD_MUTEX_INIT,
        "_pthread_mutex_lock" => f::PTHREAD_MUTEX_LOCK,
        "_pthread_mutex_unlock" => f::PTHREAD_MUTEX_UNLOCK,
        "_pthread_mutex_trylock" => f::PTHREAD_MUTEX_TRYLOCK,
        "_pthread_mutex_destroy" => f::PTHREAD_MUTEX_DESTROY,
        "_pthread_mutexattr_init" | "_pthread_mutexattr_destroy"
        | "_pthread_mutexattr_settype" => f::PTHREAD_ATTR,
        "_pthread_rwlock_init" => f::PTHREAD_RWLOCK_INIT,
        "_pthread_rwlock_rdlock" => f::PTHREAD_RWLOCK_RDLOCK,
        "_pthread_rwlock_wrlock" => f::PTHREAD_RWLOCK_WRLOCK,
        "_pthread_rwlock_unlock" => f::PTHREAD_RWLOCK_UNLOCK,
        "_pthread_rwlock_destroy" => f::PTHREAD_RWLOCK_DESTROY,
        "_pthread_cond_init" => f::PTHREAD_COND_INIT,
        "_pthread_cond_wait" => f::PTHREAD_COND_WAIT,
        "_pthread_cond_timedwait" => f::PTHREAD_COND_TIMEDWAIT,
        "_pthread_cond_signal" => f::PTHREAD_COND_SIGNAL,
        "_pthread_cond_broadcast" => f::PTHREAD_COND_BROADCAST,
        "_pthread_cond_destroy" => f::PTHREAD_COND_DESTROY,
        "_pthread_create" => f::PTHREAD_CREATE,
        "_pthread_join" => f::PTHREAD_JOIN,
        "_pthread_detach" => f::PTHREAD_DETACH,
        "_pthread_exit" => f::PTHREAD_EXIT,
        "_pthread_main_np" => f::PTHREAD_MAIN_NP,
        "_pthread_threadid_np" => f::PTHREAD_THREADID_NP,
        "_pthread_get_stackaddr_np" => f::PTHREAD_GET_STACKADDR_NP,
        "_pthread_get_stacksize_np" => f::PTHREAD_GET_STACKSIZE_NP,
        "_pthread_setname_np" => f::PTHREAD_SETNAME_NP,
        "_pthread_getname_np" => f::PTHREAD_GETNAME_NP,
        "_pthread_attr_init" | "_pthread_attr_destroy" | "_pthread_attr_setdetachstate"
        | "_pthread_attr_setstacksize" | "_pthread_attr_setguardsize"
        | "_pthread_attr_setinheritsched" | "_pthread_condattr_init"
        | "_pthread_condattr_destroy" | "_pthread_rwlockattr_init"
        | "_pthread_rwlockattr_destroy" => f::PTHREAD_ATTR,
        "_sched_yield" => f::SCHED_YIELD,
        "_os_unfair_lock_lock" | "_os_unfair_recursive_lock_lock" => f::OS_UNFAIR_LOCK_LOCK,
        "_os_unfair_lock_unlock" | "_os_unfair_recursive_lock_unlock" => {
            f::OS_UNFAIR_LOCK_UNLOCK
        }
        "_os_unfair_lock_trylock" | "_os_unfair_recursive_lock_trylock" => {
            f::OS_UNFAIR_LOCK_TRYLOCK
        }
        "_os_unfair_lock_assert_owner" | "_os_unfair_lock_assert_not_owner"
        | "_os_unfair_recursive_lock_assert_owner" => f::OS_UNFAIR_LOCK_ASSERT,
        "__dyld_image_count" => f::DYLD_IMAGE_COUNT,
        "__dyld_get_image_name" => f::DYLD_GET_IMAGE_NAME,
        "__dyld_get_image_header" => f::DYLD_GET_IMAGE_HEADER,
        "__dyld_get_image_vmaddr_slide" => f::DYLD_GET_IMAGE_VMADDR_SLIDE,
        "__dyld_register_func_for_add_image" => f::DYLD_REGISTER_ADD_IMAGE,
        "__dyld_register_func_for_remove_image" => f::DYLD_REGISTER_REMOVE_IMAGE,
        "__dyld_get_image_uuid" => f::DYLD_GET_IMAGE_UUID,
        "__dyld_get_program_sdk_version" => f::DYLD_GET_PROGRAM_SDK_VERSION,
        "__dyld_get_sdk_version" => f::DYLD_GET_SDK_VERSION,
        "__dyld_get_min_os_version" => f::DYLD_GET_MIN_OS_VERSION,
        "__dyld_image_path_containing_address" => f::DYLD_IMAGE_PATH_CONTAINING_ADDRESS,
        "__dyld_find_unwind_sections" => f::DYLD_FIND_UNWIND_SECTIONS,
        "__dyld_is_objc_constant" => f::DYLD_IS_OBJC_CONSTANT,
        "_fwrite" => f::FWRITE,
        "_fread" => f::FREAD,
        "_fputs" => f::FPUTS,
        "_fputc" => f::FPUTC,
        "_putchar" => f::PUTCHAR,
        "_puts" => f::PUTS,
        "_fflush" => f::FFLUSH,
        "_fopen" => f::FOPEN,
        "_fclose" => f::FCLOSE,
        "_fseek" => f::FSEEK,
        "_ftell" => f::FTELL,
        "_rewind" => f::REWIND,
        "_fgets" => f::FGETS,
        "_fgetc" | "_getc" => f::FGETC,
        "_ungetc" => f::UNGETC,
        "_feof" => f::FEOF,
        "_ferror" => f::FERROR,
        "_clearerr" => f::CLEARERR,
        "_fileno" => f::FILENO,
        "_printf" => f::PRINTF,
        "_vprintf" => f::VPRINTF,
        "_fprintf" => f::FPRINTF,
        "_vfprintf" => f::VFPRINTF,
        "_sprintf" => f::SPRINTF,
        "_vsprintf" => f::VSPRINTF,
        "_snprintf" => f::SNPRINTF,
        "_vsnprintf" => f::VSNPRINTF,
        "_asprintf" => f::ASPRINTF,
        "_vasprintf" => f::VASPRINTF,
        "_dprintf" => f::DPRINTF,
        "_vdprintf" => f::VDPRINTF,
        "_strcmp" => f::STRCMP,
        "_strncmp" => f::STRNCMP,
        "_strchr" => f::STRCHR,
        "_strrchr" => f::STRRCHR,
        "_strstr" => f::STRSTR,
        "_strcpy" => f::STRCPY,
        "_strncpy" => f::STRNCPY,
        "_strcat" => f::STRCAT,
        "_strncat" => f::STRNCAT,
        "_strdup" => f::STRDUP,
        "_strndup" => f::STRNDUP,
        "_strlen" => f::STRLEN,
        "_memchr" => f::MEMCHR,
        "_memcpy" => f::MEMCPY,
        "_memmove" => f::MEMMOVE,
        "_memset" => f::MEMSET,
        "_memcmp" => f::MEMCMP,
        "_bzero" => f::BZERO,
        "_strerror" => f::STRERROR,
        "_strerror_r" => f::STRERROR_R,
        "_strtol" => f::STRTOL,
        "_strtoll" => f::STRTOLL,
        "_strtoul" | "_strtoull" => f::STRTOUL,
        "_strtod" => f::STRTOD,
        "_atoi" | "_atol" => f::ATOI,
        "_atof" => f::ATOF,
        "_qsort" => f::QSORT,
        "_bsearch" => f::BSEARCH,
        "__Block_copy" | "___Block_copy" => f::BLOCK_COPY,
        "__Block_release" | "___Block_release" => f::BLOCK_RELEASE,
        "_dispatch_apply" => f::DISPATCH_APPLY,
        "_dispatch_barrier_async" | "_dispatch_barrier_sync" => f::DISPATCH_BARRIER,
        "_dispatch_data_create" => f::DISPATCH_DATA_CREATE,
        "_dispatch_data_get_size" => f::DISPATCH_DATA_GET_SIZE,
        "_dispatch_data_copy_region" => f::DISPATCH_DATA_COPY_REGION,
        "_dispatch_data_create_concat" => f::DISPATCH_DATA_CREATE_CONCAT,
        "_dispatch_data_create_map" => f::DISPATCH_DATA_CREATE_MAP,
        "_dispatch_data_apply" => f::DISPATCH_DATA_APPLY,
        "_dispatch_data_create_subrange" => f::DISPATCH_DATA_CREATE_SUBRANGE,
        "_dispatch_io_create" => f::DISPATCH_IO_CREATE,
        "_dispatch_io_create_with_path" => f::DISPATCH_IO_CREATE_WITH_PATH,
        "_dispatch_io_create_with_io" => f::DISPATCH_IO_CREATE,
        "_dispatch_io_read" => f::DISPATCH_IO_READ,
        "_dispatch_io_write" => f::DISPATCH_IO_WRITE,
        "_dispatch_io_close" => f::DISPATCH_IO_CLOSE,
        "_dispatch_io_set_interval" | "_dispatch_io_set_high_water"
        | "_dispatch_io_set_low_water" => f::DISPATCH_IO_SET,
        "_dispatch_read" => f::DISPATCH_READ,
        "_dispatch_write" => f::DISPATCH_WRITE,
        "_dispatch_source_create" => f::DISPATCH_SOURCE_CREATE,
        "_dispatch_source_set_event_handler" => f::DISPATCH_SOURCE_SET_EVENT_HANDLER,
        "_dispatch_source_set_cancel_handler" => f::DISPATCH_SOURCE_SET_CANCEL_HANDLER,
        "_dispatch_source_set_registration_handler" => {
            f::DISPATCH_SOURCE_SET_REGISTRATION_HANDLER
        }
        "_dispatch_source_set_timer" => f::DISPATCH_SOURCE_SET_TIMER,
        "_dispatch_source_cancel" => f::DISPATCH_SOURCE_CANCEL,
        "_dispatch_source_get_data" => f::DISPATCH_SOURCE_GET_DATA,
        "_dispatch_source_get_handle" => f::DISPATCH_SOURCE_GET_HANDLE,
        "_dispatch_source_get_mask" => f::DISPATCH_SOURCE_GET_MASK,
        "_dispatch_source_testcancel" => f::DISPATCH_SOURCE_TESTCANCEL,
        "_dispatch_resume" => f::DISPATCH_RESUME,
        "_dispatch_suspend" => f::DISPATCH_SUSPEND,
        "_dispatch_semaphore_create" => f::DISPATCH_SEMAPHORE_CREATE,
        "_dispatch_semaphore_signal" => f::DISPATCH_SEMAPHORE_SIGNAL,
        "_dispatch_semaphore_wait" => f::DISPATCH_SEMAPHORE_WAIT,
        "_dispatch_group_async" => f::DISPATCH_GROUP_ASYNC,
        "_dispatch_group_wait" => f::DISPATCH_GROUP_WAIT,
        "_dispatch_queue_get_label" => f::DISPATCH_QUEUE_GET_LABEL,
        "_dispatch_queue_set_specific" => f::DISPATCH_QUEUE_SET_SPECIFIC,
        "_dispatch_queue_get_specific" => f::DISPATCH_QUEUE_GET_SPECIFIC,
        "_dispatch_get_specific" => f::DISPATCH_GET_SPECIFIC,
        "_dispatch_set_target_queue" => f::DISPATCH_SET_TARGET_QUEUE,
        "_dispatch_walltime" => f::DISPATCH_WALLTIME,
        "_dispatch_set_finalizer_f" => f::DISPATCH_SET_FINALIZER,
        "_CMTimeMake" => f::CMTIME_MAKE,
        "_CMTimeMakeWithSeconds" => f::CMTIME_MAKE_WITH_SECONDS,
        "_CMTimeGetSeconds" => f::CMTIME_GET_SECONDS,
        "_CMTimeAdd" => f::CMTIME_ADD,
        "_CMTimeSubtract" => f::CMTIME_SUBTRACT,
        "_CMTimeCompare" => f::CMTIME_COMPARE,
        "_CMTimeConvertScale" => f::CMTIME_CONVERT_SCALE,
        "_CMTimeMakeFromDictionary" => f::CMTIME_MAKE_FROM_DICTIONARY,
        "_CMTimeRangeContainsTime" => f::CMTIME_RANGE_CONTAINS_TIME,
        "_CMTimeRangeContainsTimeRange" => f::CMTIME_RANGE_CONTAINS_RANGE,
        "_CMTimeRangeEqual" => f::CMTIME_RANGE_EQUAL,
        "_CMTimeRangeFromTimeToTime" => f::CMTIME_RANGE_FROM_TIME_TO_TIME,
        "_CMTimeRangeGetEnd" => f::CMTIME_RANGE_GET_END,
        "_CMTimeRangeGetIntersection" => f::CMTIME_RANGE_GET_INTERSECTION,
        "_CMTimeRangeGetUnion" => f::CMTIME_RANGE_GET_UNION,
        "___sincos_stret" => f::SINCOS_STRET,
        "___sincosf_stret" => f::SINCOSF_STRET,
        "___invert_d2" => f::INVERT_D2,
        "___invert_d3" => f::INVERT_D3,
        "___invert_d4" => f::INVERT_D4,
        "___invert_f2" => f::INVERT_F2,
        "___invert_f3" => f::INVERT_F3,
        "___invert_f4" => f::INVERT_F4,
        "_dispatch_source_merge_data" => f::DISPATCH_SOURCE_MERGE_DATA,
        "_getsectiondata" => f::GETSECTIONDATA,
        "_getsectdata" => f::GETSECTDATA,
        "_getsectionbyname" => f::GETSECTIONBYNAME,
        "_getsegmentdata" => f::GETSEGMENTDATA,
        "_getsegdata" => f::GETSEGDATA,
        "_getsectbynamefromheader" => f::GETSECTBYNAMEFROMHEADER,
        "_getsegmentbynamefromheader" => f::GETSEGMENTBYNAMEFROMHEADER,
        "___chkstk_darwin" => f::CHKSTK,
        "_memset_pattern16" => f::MEMSET_PATTERN16,
        "_getaddrinfo" => f::GETADDRINFO,
        "_freeaddrinfo" => f::FREEADDRINFO,
        "_getnameinfo" => f::GETNAMEINFO,
        "_gai_strerror" => f::GAI_STRERROR,
        "_socket" => f::SOCKET,
        "_connect" | "_connect$NOCANCEL" => f::CONNECT,
        "_connectx" => f::CONNECTX,
        "_disconnectx" => f::DISCONNECTX,
        "_bind" => f::BIND,
        "_listen" => f::LISTEN,
        "_accept" | "_accept$NOCANCEL" => f::ACCEPT,
        "_send" | "_send$NOCANCEL" => f::SEND,
        "_recv" | "_recv$NOCANCEL" => f::RECV,
        "_sendto" | "_sendto$NOCANCEL" => f::SENDTO,
        "_recvfrom" | "_recvfrom$NOCANCEL" => f::RECVFROM,
        "_sendmsg" | "_sendmsg$NOCANCEL" => f::SENDMSG,
        "_recvmsg" | "_recvmsg$NOCANCEL" => f::RECVMSG,
        "_shutdown" => f::SHUTDOWN,
        "_getsockname" => f::GETSOCKNAME,
        "_getpeername" => f::GETPEERNAME,
        "_setsockopt" => f::SETSOCKOPT,
        "_getsockopt" => f::GETSOCKOPT,
        "_socketpair" => f::SOCKETPAIR,
        "_kqueue" => f::KQUEUE,
        "_kevent" => f::KEVENT,
        "_poll" => f::POLL,
        "_select" => f::SELECT,
        "_SCNetworkReachabilityCreateWithName" => f::SC_REACH_CREATE_NAME,
        "_SCNetworkReachabilityCreateWithAddress" => f::SC_REACH_CREATE_ADDR,
        "_SCNetworkReachabilityGetFlags" => f::SC_REACH_GET_FLAGS,
        "_SCNetworkReachabilitySetCallback" => f::SC_REACH_SET_CALLBACK,
        "_SCNetworkReachabilityScheduleWithRunLoop" => f::SC_REACH_SCHEDULE,
        "_SCNetworkReachabilityUnscheduleFromRunLoop" => f::SC_REACH_UNSCHEDULE,
        "_sem_open" => f::SEM_OPEN,
        "_sem_close" => f::SEM_CLOSE,
        "_sem_wait" => f::SEM_WAIT,
        "_sem_post" => f::SEM_POST,
        "_signal" => f::SIGNAL,
        "_sigaction" => f::SIGACTION,
        "_raise" => f::RAISE,
        "_kill" => f::KILL,
        "_mach_task_self" | "_task_self_trap" => f::MACH_TASK_SELF,
        "_mach_thread_self" | "_thread_self_trap" => f::MACH_THREAD_SELF,
        "_vm_allocate" => f::VM_ALLOCATE,
        "_vm_deallocate" => f::VM_DEALLOCATE,
        "_vm_protect" => f::VM_PROTECT,
        "_os_log" | "_os_log_error" | "_os_log_debug" | "_os_log_info" | "_os_log_fault" => {
            f::OS_LOG
        }
        "_os_log_create" => f::OS_LOG_CREATE,
        "_backtrace" => f::BACKTRACE,
        "__NSGetArgv" => f::NS_GET_ARGV,
        "__NSGetArgc" => f::NS_GET_ARGC,
        "__NSGetMachExecuteHeader" => f::NS_GET_MACH_EXECUTE_HEADER,
        "_getrusage" => f::GETRUSAGE,
        "_CFRetain" => f::CF_RETAIN,
        "_CFRelease" => f::CF_RELEASE,
        "_CFAutorelease" => f::CF_AUTORELEASE,
        "_dispatch_once_f" => f::DISPATCH_ONCE_F,
        "_dispatch_async_f" => f::DISPATCH_ASYNC_F,
        "_dispatch_sync_f" => f::DISPATCH_SYNC_F,
        "_dispatch_after_f" => f::DISPATCH_AFTER_F,
        "_dispatch_group_async_f" => f::DISPATCH_GROUP_ASYNC_F,
        "_dispatch_activate" => f::DISPATCH_ACTIVATE,
        "_dispatch_release" => f::DISPATCH_RELEASE,
        "_dispatch_set_context" => f::DISPATCH_SET_CONTEXT,
        "_dispatch_get_context" => f::DISPATCH_GET_CONTEXT,
        "_dispatch_source_set_event_handler_f" => f::DISPATCH_SOURCE_SET_EVENT_HANDLER_F,
        "_dispatch_assert_queue$V2" => f::NOOP_ZERO,
        "__os_log_impl" => f::OS_LOG_IMPL,
        "_os_log_type_enabled" => f::OS_LOG_TYPE_ENABLED,
        "_os_signpost_enabled" | "_os_signpost_id_generate" | "_os_signpost_id_make_with_pointer"
        | "__os_signpost_emit_with_name_impl" => f::OS_SIGNPOST,
        "_os_release" => f::NOOP_ZERO,
        "_uuid_generate" | "_uuid_generate_random" | "_uuid_generate_time" => f::UUID_GENERATE,
        "_uuid_clear" => f::UUID_CLEAR,
        "_uuid_compare" => f::UUID_COMPARE,
        "_uuid_copy" => f::UUID_COPY,
        "_uuid_is_null" => f::UUID_IS_NULL,
        "_uuid_parse" => f::UUID_PARSE,
        "_uuid_unparse" | "_uuid_unparse_upper" | "_uuid_unparse_lower" => f::UUID_UNPARSE,
        "_gmtime" | "_gmtime_r" => f::GMTIME,
        "_localtime" | "_localtime_r" => f::LOCALTIME,
        "_mktime" => f::MKTIME,
        "_strftime" => f::STRFTIME,
        "_tzset" => f::TZSET,
        "___toupper" => f::TOUPPER,
        "___tolower" => f::TOLOWER,
        "___memcpy_chk" => f::MEMCPY_CHK,
        "___memmove_chk" => f::MEMMOVE_CHK,
        "___memset_chk" => f::MEMSET_CHK,
        "___strcat_chk" => f::STRCAT_CHK,
        "___strlcat_chk" => f::STRLCAT_CHK,
        "___strlcpy_chk" => f::STRLCPY,
        "_strlcpy" => f::STRLCPY,
        "_strlcat" => f::STRLCAT,
        "_strnlen" => f::STRNLEN,
        "_strspn" => f::STRSPN,
        "_strcspn" => f::STRCSPN,
        "_strncasecmp_l" | "_strncasecmp" => f::STRNCASECMP,
        "_strtod_l" | "_strtof_l" | "_strtold_l" => f::STRTOD_L,
        "_sscanf" => f::SSCANF,
        "_getline" => f::GETLINE,
        "_putc" => f::FPUTC,
        "__NSGetExecutablePath" => f::NS_GET_EXECUTABLE_PATH,
        "_confstr" => f::CONFSTR,
        "_sysdir_start_search_path_enumeration" | "_sysdir_get_next_search_path_enumeration" => {
            f::SYSDIR_ENUM
        }
        "_getattrlist" | "_fgetxattr" | "_getxattr" | "_fsetxattr" | "_setxattr"
        | "_listxattr" | "_copyfile" | "_fcopyfile" | "_removefile" | "_removefile_state_alloc"
        | "_removefile_state_free" | "_removefile_state_get" | "_removefile_state_set"
        | "_fsctl" | "_quotactl" | "_mktemp" => f::ENOSYS_FAIL,
        "_fts_open" => f::FTS_OPEN,
        "_fts_close" | "_fts_read" | "_fts_set" => f::NOOP_ZERO,
        "_chflags" | "_chown" | "_fchown" | "_flockfile" | "_funlockfile" => f::NOOP_ZERO,
        "_getpwnam_r" => f::GETPWNAM_R,
        "_getpwuid_r" => f::GETPWUID_R,
        "_getgrnam_r" => f::GETGRNAM_R,
        "_getgrgid_r" => f::GETGRGID_R,
        "_mbrtowc" => f::MBRTWC,
        "_mbstowcs" => f::MBSTOWCS,
        "_wcrtomb" => f::WCRTOMB,
        "_wcstombs" => f::WCSTOMBS,
        "_setlocale" => f::SETLOCALE,
        "_uselocale" => f::USELOCALE,
        "_nl_langinfo" => f::NL_LANGINFO,
        "___maskrune" => f::MASKRUNE,
        "____mb_cur_max_l" => f::MB_CUR_MAX,
        "_random" => f::RANDOM_FN,
        "_srandomdev" | "_srandom" => f::NOOP_ZERO,
        "_div" => f::DIV_FN,
        "_qos_class_self" => f::QOS_CLASS_SELF,
        "_pthread_getugid_np" => f::PTHREAD_GETUGID_NP,
        "_voucher_adopt" | "_voucher_copy" => f::NOOP_ZERO,
        "_vm_copy" => f::VM_COPY,
        "_malloc_create_zone" => f::MALLOC_CREATE_ZONE,
        "_malloc_set_zone_name" => f::NOOP_ZERO,
        "_malloc_zone_from_ptr" => f::MALLOC_ZONE_FROM_PTR,
        "_statfs" => f::STATFS,
        "_fstatfs" => f::FSTATFS,
        "_utimes" | "_futimes" => f::UTIMES,
        "_setattrlist" => f::SETATTRLIST,
        "_fsetattrlist" => f::FSETATTRLIST,
        "_setattrlistat" => f::SETATTRLISTAT,
        "_CFEqual" => f::CF_EQUAL,
        "_CFHash" => f::CF_HASH,
        "_CFNumberIsFloatType" => f::CG_ZERO,
        "_CGAffineTransformEqualToTransform" => f::CG_TRANSFORM_EQUAL,
        "_CGColorSpaceCreateWithName" => f::CG_COLORSPACE_CREATE_WITH_NAME,
        "_CGColorSpaceGetBaseColorSpace" | "_CGImageCreateWithMaskingColors"
        | "_CGPathCreateCopyByDashingPath" | "_CGPathCreateCopyByStrokingPath" => {
            f::CG_RETURN_ARG0
        }
        "_CGColorSpaceGetColorTable" | "_CGColorSpaceGetColorTableCount"
        | "_CGContextDrawLayerAtPoint" | "_CGContextDrawLayerInRect" | "_CGContextEOClip"
        | "_CGContextEOFillPath" | "_CGContextShowGlyphsAtPositions" | "_CGPathAddEllipseInRect"
        | "_CGPathAddRelativeArc" => f::CG_ZERO,
        "_CGPointMakeWithDictionaryRepresentation" | "_CGSizeMakeWithDictionaryRepresentation"
        | "_CGRectMakeWithDictionaryRepresentation" => f::CG_MAKE_WITH_DICT,
        "__Znwm" | "__Znam" => f::CXX_NEW,
        "__ZnwmSt11align_val_t" | "__ZnamSt11align_val_t" => f::CXX_NEW_ALIGN,
        "__ZdlPv" | "__ZdaPv" | "__ZdlPvm" | "__ZdlPvmSt11align_val_t" | "__ZdaPvm"
        | "__ZdaPvmSt11align_val_t" => f::CXX_DELETE,
        "__ZNSt3__112basic_stringIcNS_11char_traitsIcEENS_9allocatorIcEEE6appendEPKc" => {
            f::CXX_STRING_APPEND_CSTR
        }
        "__ZNSt3__112basic_stringIcNS_11char_traitsIcEENS_9allocatorIcEEE6appendEPKcm" => {
            f::CXX_STRING_APPEND_CSTR_N
        }
        "__ZNSt3__112basic_stringIcNS_11char_traitsIcEENS_9allocatorIcEEE6appendEmc" => {
            f::CXX_STRING_APPEND_NC
        }
        "__ZNSt3__112basic_stringIcNS_11char_traitsIcEENS_9allocatorIcEEE6assignEPKc" => {
            f::CXX_STRING_ASSIGN_CSTR
        }
        "__ZNSt3__112basic_stringIcNS_11char_traitsIcEENS_9allocatorIcEEE6insertEmPKc" => {
            f::CXX_STRING_INSERT_CSTR
        }
        "__ZNSt3__112basic_stringIcNS_11char_traitsIcEENS_9allocatorIcEEE6insertEmPKcm" => {
            f::CXX_STRING_INSERT_CSTR_N
        }
        "__ZNSt3__112basic_stringIcNS_11char_traitsIcEENS_9allocatorIcEEE6resizeEmc" => {
            f::CXX_STRING_RESIZE
        }
        "__ZNSt3__112basic_stringIcNS_11char_traitsIcEENS_9allocatorIcEEE7reserveEm" => {
            f::CXX_STRING_RESERVE
        }
        "__ZNSt3__112basic_stringIcNS_11char_traitsIcEENS_9allocatorIcEEE9push_backEc" => {
            f::CXX_STRING_PUSH_BACK
        }
        "__ZNSt3__112basic_stringIcNS_11char_traitsIcEENS_9allocatorIcEEEaSERKS5_" => {
            f::CXX_STRING_ASSIGN
        }
        "__ZSt3__1plIcNS_11char_traitsIcEENS_9allocatorIcEEEENS_12basic_stringIT_T0_T1_EEPKS6_RKS9_" => {
            f::CXX_STRING_PLUS
        }
        "__ZNSt3__15mutex4lockEv" => f::CXX_MUTEX_LOCK,
        "__ZNSt3__15mutex6unlockEv" => f::CXX_MUTEX_UNLOCK,
        "__ZNSt3__15mutexC1Ev" | "__ZNSt3__15mutexD1Ev" | "__ZNSt3__118condition_variableC1Ev"
        | "__ZNSt3__118condition_variableD1Ev" | "__ZNSt3__118condition_variable10notify_allEv"
        | "__ZNSt3__118condition_variable10notify_oneEv" => f::NOOP_ZERO,
        "__ZNSt3__118condition_variable4waitERNS_11unique_lockINS_5mutexEEE" => {
            f::CXX_COND_WAIT
        }
        "__ZNSt3__16thread20hardware_concurrencyEv" => f::CXX_HARDWARE_CONCURRENCY,
        "__ZNSt3__19to_stringEi" | "__ZNSt3__19to_stringEj" | "__ZNSt3__19to_stringEm"
        | "__ZNSt3__19to_stringEy" => f::CXX_TO_STRING,
        "__ZNSt3__111__call_onceERVmPvPFvS2_E" => f::CXX_CALL_ONCE,
        "__ZNSt3__112__next_primeEm" => f::CXX_NEXT_PRIME,
        "__ZNSt11logic_errorC2EPKc" | "__ZNSt12length_errorC2EPKc"
        | "__ZNSt20bad_array_new_lengthC1Ev" => f::CXX_EXCEPTION_CTOR,
        "__ZNSt12length_errorD1Ev" | "__ZNSt20bad_array_new_lengthD1Ev"
        | "__ZNSt11logic_errorD1Ev" => f::NOOP_ZERO,
        "___cxa_allocate_exception" => f::CXA_ALLOCATE_EXCEPTION,
        "___cxa_free_exception" => f::CXA_FREE_EXCEPTION,
        "___cxa_begin_catch" => f::CXA_BEGIN_CATCH,
        "___cxa_end_catch" => f::CXA_END_CATCH,
        "___cxa_demangle" => f::CXA_DEMANGLE,
        "___cxa_rethrow" | "___cxa_pure_virtual" | "___cxa_bad_typeid" => f::TERMINATE,
        "___dynamic_cast" => f::DYNAMIC_CAST,
        "___gxx_personality_v0" => f::GXX_PERSONALITY,
        "__ZSt9terminatev" => f::TERMINATE,
        "___divti3" => f::DIVTI3,
        "___modti3" => f::MODTI3,
        "___udivti3" => f::UDIVTI3,
        "___umodti3" => f::UMODTI3,
        "_swift_once" => f::SWIFT_ONCE,
        _ => return None,
    })
}

/// Math symbol to kind id (index = MATH_BASE + kind).
/// Double kinds 0-59, float kinds mirror at +100.
fn math_kind(name: &str) -> Option<u32> {
    let kind = match name {
        "_sin" => 0,
        "_cos" => 1,
        "_tan" => 2,
        "_asin" => 3,
        "_acos" => 4,
        "_atan" => 5,
        "_sinh" => 6,
        "_cosh" => 7,
        "_tanh" => 8,
        "_asinh" => 9,
        "_acosh" => 10,
        "_atanh" => 11,
        "_exp" => 12,
        "_exp2" => 13,
        "_expm1" => 14,
        "_log" => 15,
        "_log2" => 16,
        "_log10" => 17,
        "_log1p" => 18,
        "_sqrt" => 19,
        "_cbrt" => 20,
        "_erf" => 21,
        "_erfc" => 22,
        "_tgamma" => 23,
        "_j0" => 24,
        "_j1" => 25,
        "_y0" => 26,
        "_y1" => 27,
        "_fabs" => 28,
        "_floor" => 29,
        "_ceil" => 30,
        "_round" => 31,
        "_trunc" => 32,
        "_rint" | "_nearbyint" => 33,
        "_logb" => 34,
        "___exp10" => 35,
        "_atan2" => 40,
        "_pow" => 41,
        "_hypot" => 42,
        "_fmod" => 43,
        "_remainder" => 44,
        "_fdim" => 45,
        "_nextafter" => 46,
        "_copysign" => 47,
        "_fmax" => 48,
        "_fmin" => 49,
        "_scalbn" | "_ldexp" => 50,
        "_jn" => 51,
        "_yn" => 52,
        "_lgamma_r" => 53,
        "_nan" => 54,
        "_frexp" => 55,
        "_modf" => 56,
        "_fma" => 57,
        "_remquo" => 58,
        "_sinf" => 100,
        "_cosf" => 101,
        "_tanf" => 102,
        "_asinf" => 103,
        "_acosf" => 104,
        "_atanf" => 105,
        "_sinhf" => 106,
        "_coshf" => 107,
        "_tanhf" => 108,
        "_asinhf" => 109,
        "_acoshf" => 110,
        "_atanhf" => 111,
        "_expf" => 112,
        "_exp2f" => 113,
        "_expm1f" => 114,
        "_logf" => 115,
        "_log2f" => 116,
        "_log10f" => 117,
        "_log1pf" => 118,
        "_sqrtf" => 119,
        "_cbrtf" => 120,
        "_erff" => 121,
        "_erfcf" => 122,
        "_tgammaf" => 123,
        "_fabsf" => 128,
        "_floorf" => 129,
        "_ceilf" => 130,
        "_roundf" => 131,
        "_truncf" => 132,
        "_rintf" | "_nearbyintf" => 133,
        "_logbf" => 134,
        "_atan2f" => 140,
        "_powf" => 141,
        "_hypotf" => 142,
        "_fmodf" => 143,
        "_remainderf" => 144,
        "_fdimf" => 145,
        "_nextafterf" => 146,
        "_copysignf" => 147,
        "_fmaxf" => 148,
        "_fminf" => 149,
        "_scalbnf" | "_ldexpf" => 150,
        "_lgammaf_r" => 153,
        "_nanf" => 154,
        "_frexpf" => 155,
        "_modff" => 156,
        "_fmaf" => 157,
        "_remquof" => 158,
        _ => return None,
    };
    Some(kind)
}

enum Fd {
    Stdout,
    Stderr,
    Stdin,
    File(std::fs::File),
    Dir(PathBuf),
    PipeRead(u64),
    PipeWrite(u64),
    /// Real egress socket (guest_sockets). Shared so dup
    /// keeps one file description, O_NONBLOCK included.
    Socket(Rc<std::cell::RefCell<crate::guest_sockets::GuestSocket>>),
    /// Guest kqueue (darwin-kernel events). Shared so dup
    /// keeps one registration set.
    Kqueue(Rc<std::cell::RefCell<darwin_kernel::events::Kqueue>>),
}

/// One pipe's queue plus how many descriptors hold each
/// end, so EOF (last writer gone) and EPIPE (last reader
/// gone) are observable instead of every empty read
/// looking like EOF.
struct PipeBuf {
    buf: VecDeque<u8>,
    readers: usize,
    writers: usize,
}

impl PipeBuf {
    fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    fn len(&self) -> usize {
        self.buf.len()
    }
}

/// Per-descriptor flags: `FD_CLOEXEC`/`FD_CLOFORK` plus the
/// `O_NONBLOCK` status a `pipe2`/`fcntl` set. Kept beside
/// the fd table so the `Fd` kinds stay plain.
#[derive(Clone, Copy, Default)]
struct FdFlags {
    cloexec: bool,
    clofork: bool,
    nonblock: bool,
}

/// Darwin flag values for the pipe2/dup3/fcntl paths
/// (`sys/fcntl.h`).
const O_NONBLOCK: i32 = 0x0004;
const O_CLOEXEC: i32 = 0x0100_0000;
const O_CLOFORK: i32 = 0x0800_0000;
const FD_CLOEXEC: i32 = 1;
const FD_CLOFORK: i32 = 2;

struct DirState {
    entries: Vec<(String, u8)>,
    index: usize,
    dirent_addr: u64,
}

struct SourceState {
    source_type: u64,
    handle: u64,
    mask: u64,
    queue: u64,
    event_handler: u64,
    cancel_handler: u64,
    registration_handler: u64,
    timer: Option<(u64, u64, u64)>,
    resumed: bool,
    cancelled: bool,
    data: u64,
}

struct IoState {
    fd: i32,
    path: Option<PathBuf>,
}

/// One SCNetworkReachability object: the single-path flags
/// for its target plus the guest callback, fired once when
/// scheduled (the path never changes in this runtime).
struct ReachState {
    target: Option<crate::guest_sockets::GuestAddr>,
    callback: u64,
    context: u64,
}

/// libSystem bridge state, held in HleState.
/// Guest mach counter rate: every iPhone counter runs at
/// 24 MHz, and Apple audio libraries convert
/// `mach_absolute_time` with a hardcoded 1/24000000
/// constant instead of asking `mach_timebase_info`. The
/// guest therefore sees a virtual 24 MHz counter so both
/// conversion styles agree (research round 28, iDroid
/// #447; semantics only, our own code).
pub const MACH_TICKS_PER_SECOND: u64 = 24_000_000;
/// `mach_timebase_info` numer: nanoseconds per tick is
/// 125/3, i.e. one tick every 41.67 ns at 24 MHz.
pub const MACH_TIMEBASE_NUMER: u32 = 125;
/// `mach_timebase_info` denom.
pub const MACH_TIMEBASE_DENOM: u32 = 3;

/// 24 MHz ticks for an elapsed nanosecond count.
pub fn mach_ticks_from_ns(ns: u64) -> u64 {
    ((ns as u128 * 24) / 1000) as u64
}

/// Elapsed nanoseconds for a 24 MHz tick count, through
/// the 125/3 timebase.
pub fn mach_ns_from_ticks(ticks: u64) -> u64 {
    ((ticks as u128 * MACH_TIMEBASE_NUMER as u128) / MACH_TIMEBASE_DENOM as u128) as u64
}

/// The session mach clock: the single elapsed source
/// behind `mach_absolute_time`, `mach_continuous_time`,
/// `clock_gettime(CLOCK_MONOTONIC)`, `CACurrentMediaTime`,
/// display-link timestamps, and the frame pacer. Ticks
/// are `elapsed_ns * 24 / 1000` from the session start
/// instant, guarded monotonic non-decreasing. There is
/// no sleep model, so continuous time (sleep-inclusive
/// on hardware) equals absolute time here.
pub struct MachClock {
    start: Instant,
    /// Probe hook component: nanoseconds added to the
    /// wall elapsed so probes can advance the clock by a
    /// known amount. Guest code cannot reach this.
    virtual_ns: Cell<u64>,
    last_ns: Cell<u64>,
    last_ticks: Cell<u64>,
}

impl MachClock {
    pub fn new() -> Self {
        Self {
            start: Instant::now(),
            virtual_ns: Cell::new(0),
            last_ns: Cell::new(0),
            last_ticks: Cell::new(0),
        }
    }

    /// Monotonic elapsed nanoseconds since session start.
    pub fn elapsed_ns(&self) -> u64 {
        let raw = (self.start.elapsed().as_nanos().min(u64::MAX as u128) as u64)
            .saturating_add(self.virtual_ns.get());
        let value = raw.max(self.last_ns.get());
        self.last_ns.set(value);
        value
    }

    /// Current 24 MHz tick count, non-decreasing.
    pub fn ticks(&self) -> u64 {
        let value = mach_ticks_from_ns(self.elapsed_ns()).max(self.last_ticks.get());
        self.last_ticks.set(value);
        value
    }

    /// `mach_timebase_info` (numer, denom).
    pub fn timebase(&self) -> (u32, u32) {
        (MACH_TIMEBASE_NUMER, MACH_TIMEBASE_DENOM)
    }

    /// `clock_gettime(CLOCK_MONOTONIC)` (sec, nsec) from
    /// the same elapsed source as the tick counter.
    pub fn monotonic_timespec(&self) -> (i64, i64) {
        let ns = self.elapsed_ns();
        ((ns / 1_000_000_000) as i64, (ns % 1_000_000_000) as i64)
    }

    /// `CACurrentMediaTime` seconds, derived from the
    /// tick count through the timebase so media time and
    /// mach conversions agree to one tick.
    pub fn media_time_secs(&self) -> f64 {
        mach_ns_from_ticks(self.ticks()) as f64 / 1_000_000_000.0
    }

    /// Advance the virtual component by `ns` (probe hook).
    pub fn advance_virtual_ns(&self, ns: u64) {
        self.virtual_ns
            .set(self.virtual_ns.get().saturating_add(ns));
    }
}

impl Default for MachClock {
    fn default() -> Self {
        Self::new()
    }
}

pub struct LibSysState {
    heap_free: Vec<(u64, u64)>,
    heap_used: HashMap<u64, (u64, u64, u64)>,
    heap_next: u64,
    errno_cell: u64,
    pthread_keys: HashMap<u64, u64>,
    pthread_values: HashMap<u64, u64>,
    next_pthread_key: u64,
    once_done: HashSet<u64>,
    once_running: HashSet<u64>,
    mutex_counts: HashMap<u64, u32>,
    semaphores: HashMap<u64, i64>,
    fds: HashMap<i32, Fd>,
    fd_flags: HashMap<i32, FdFlags>,
    closed_fds: HashSet<i32>,
    next_fd: i32,
    /// getaddrinfo results: list head -> every heap block
    /// the list owns, freed together by freeaddrinfo.
    addrinfo_allocs: HashMap<u64, Vec<u64>>,
    /// SCNetworkReachability objects by guest handle.
    reachability: HashMap<u64, ReachState>,
    pipes: HashMap<u64, PipeBuf>,
    next_pipe: u64,
    files: HashMap<u64, i32>,
    file_pushback: HashMap<u64, Vec<u8>>,
    file_eof: HashSet<u64>,
    stdout_file: u64,
    stderr_file: u64,
    stdin_file: u64,
    stdout_partial: String,
    stderr_partial: String,
    env: HashMap<String, String>,
    envp_addr: u64,
    environ_slot: u64,
    atexit_handlers: Vec<(u64, u64)>,
    pub exit_code: Option<u64>,
    pub exit_skip_atexit: bool,
    pub system_root: Option<PathBuf>,
    sandbox_dir: Option<PathBuf>,
    pub open_paths: Vec<String>,
    dir_handles: HashMap<u64, DirState>,
    next_dir: u64,
    dl_flat: HashMap<String, u64>,
    dl_by_image: HashMap<String, HashMap<String, u64>>,
    /// (header, segment, section) -> (guest addr, size).
    sections: HashMap<(u64, String, String), (u64, u64)>,
    /// (header, segment) -> (guest addr, size, fileoff, initprot, nsects).
    segments: HashMap<(u64, String), (u64, u64, u64, u32, u32)>,
    section_structs: HashMap<(u64, String, String), u64>,
    segment_structs: HashMap<(u64, String), u64>,
    dl_handles: HashMap<u64, String>,
    next_dl: u64,
    dl_error_addr: u64,
    dl_error: String,
    dispatch_data: HashMap<u64, Vec<u8>>,
    dispatch_data_empty: u64,
    dispatch_sources: HashMap<u64, SourceState>,
    /// Sources whose event handler is a C function
    /// (dispatch_source_set_event_handler_f): called with
    /// the source as context.
    source_f_handlers: HashSet<u64>,
    tm_buf: u64,
    source_types: HashMap<u64, &'static str>,
    queue_specifics: HashMap<(u64, u64), u64>,
    queue_labels: HashMap<u64, String>,
    io_objects: HashMap<u64, IoState>,
    /// Session mach clock (24 MHz virtual counter).
    pub clock: MachClock,
    pub stack_base: u64,
    pub stack_size: u64,
    pub progname: String,
    pub argc: u64,
    pub argv: u64,
    pub mach_header: u64,
    rng: u64,
    strerror_buf: u64,
    progname_addr: u64,
    main_queue_specifics: HashMap<u64, u64>,
    cxx_class_typeinfo_vtable: u64,
    cxx_si_typeinfo_vtable: u64,
    cxx_vmi_typeinfo_vtable: u64,
    cxx_length_error_vtable: u64,
    /// setattrlist state the host filesystem cannot hold:
    /// (uid, gid, flags) by (device, inode). Mode and
    /// times live on the host file itself.
    attr_overrides: HashMap<(u64, u64), (u32, u32, u32)>,
}

#[derive(Clone, Copy)]
enum CxxVtableKind {
    ClassTypeInfo,
    SiTypeInfo,
    VmiTypeInfo,
    LengthError,
}

/// Host directory holding the guest sandbox tree. The
/// launcher sets a per-app directory (its files dir) so app
/// state survives across processes and can be snapshotted;
/// probes set `IOS_RUNTIME_SANDBOX_DIR`; otherwise the
/// per-process temp directory used since the first launch.
pub fn sandbox_base() -> PathBuf {
    if let Some(dir) = SANDBOX_OVERRIDE
        .get_or_init(|| std::sync::Mutex::new(None))
        .lock()
        .unwrap()
        .clone()
    {
        return dir;
    }
    if let Some(dir) = std::env::var_os("IOS_RUNTIME_SANDBOX_DIR") {
        return PathBuf::from(dir);
    }
    // Android's temp_dir falls back to /data/local/tmp,
    // which does not exist off-device; the sandbox must
    // land somewhere writable on every host.
    let tmp = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    tmp.join(format!("ios-runtime-guest-{}", std::process::id()))
}

static SANDBOX_OVERRIDE: std::sync::OnceLock<std::sync::Mutex<Option<PathBuf>>> =
    std::sync::OnceLock::new();

/// Point the sandbox at `dir` for later launches in this
/// process. `None` restores the default resolution.
pub fn set_sandbox_override(dir: Option<PathBuf>) {
    *SANDBOX_OVERRIDE
        .get_or_init(|| std::sync::Mutex::new(None))
        .lock()
        .unwrap() = dir;
}

/// Build the guest process environment. `CA_DISABLE_ASYNCHRONOUS`
/// follows the driver verdict: `1` when rendering falls back
/// to the CPU (Core Animation's asynchronous layers can abort
/// the compositor on a Home transition there), unset on a GPU
/// verdict. An explicit same-name override wins over the
/// verdict default in both directions.
fn build_guest_env(
    driver: metal_compat::EffectiveDriver,
    ca_override: Option<&str>,
) -> HashMap<String, String> {
    let mut env = HashMap::new();
    env.insert("ICU_DATA".to_string(), "/usr/share/icu".to_string());
    env.insert(
        "HOME".to_string(),
        "/var/mobile/Containers/Data/Application/GuestApp".to_string(),
    );
    env.insert("TMPDIR".to_string(), "/tmp/".to_string());
    env.insert("PATH".to_string(), "/usr/bin:/bin:/usr/sbin:/sbin".to_string());
    env.insert("LANG".to_string(), "en_US.UTF-8".to_string());
    env.insert("TZ".to_string(), "UTC".to_string());
    env.insert("USER".to_string(), "mobile".to_string());
    env.insert("LOGNAME".to_string(), "mobile".to_string());
    env.insert("SHELL".to_string(), "/bin/sh".to_string());
    if let Some(value) = metal_compat::resolve_ca_async_env(driver, ca_override) {
        env.insert(metal_compat::CA_DISABLE_ASYNCHRONOUS.to_string(), value);
    }
    env
}

impl LibSysState {
    /// Spawn state for a guest process: the environment is
    /// keyed to the process-wide driver verdict, and a
    /// host-set `CA_DISABLE_ASYNCHRONOUS` (the launcher's
    /// guest-environment configuration) overrides the
    /// verdict default. XPC helper processes exec this
    /// binary with the host environment inherited, so they
    /// resolve the same verdict and override.
    pub fn new() -> Self {
        let ca_override = std::env::var(metal_compat::CA_DISABLE_ASYNCHRONOUS).ok();
        Self::with_guest_env(metal_compat::effective_driver(), ca_override.as_deref())
    }

    /// Spawn state with an explicit driver verdict and
    /// `CA_DISABLE_ASYNCHRONOUS` override, for probes and
    /// callers that already hold the verdict.
    pub fn with_guest_env(
        driver: metal_compat::EffectiveDriver,
        ca_override: Option<&str>,
    ) -> Self {
        let env = build_guest_env(driver, ca_override);
        Self {
            heap_free: Vec::new(),
            heap_used: HashMap::new(),
            heap_next: 0,
            errno_cell: 0,
            pthread_keys: HashMap::new(),
            pthread_values: HashMap::new(),
            next_pthread_key: 1,
            once_done: HashSet::new(),
            once_running: HashSet::new(),
            mutex_counts: HashMap::new(),
            semaphores: HashMap::new(),
            fds: HashMap::new(),
            fd_flags: HashMap::new(),
            closed_fds: HashSet::new(),
            next_fd: 3,
            addrinfo_allocs: HashMap::new(),
            reachability: HashMap::new(),
            pipes: HashMap::new(),
            next_pipe: 1,
            files: HashMap::new(),
            file_pushback: HashMap::new(),
            file_eof: HashSet::new(),
            stdout_file: 0,
            stderr_file: 0,
            stdin_file: 0,
            stdout_partial: String::new(),
            stderr_partial: String::new(),
            env,
            envp_addr: 0,
            environ_slot: 0,
            atexit_handlers: Vec::new(),
            exit_code: None,
            exit_skip_atexit: false,
            system_root: None,
            sandbox_dir: None,
            open_paths: Vec::new(),
            dir_handles: HashMap::new(),
            next_dir: 1,
            dl_flat: HashMap::new(),
            dl_by_image: HashMap::new(),
            sections: HashMap::new(),
            segments: HashMap::new(),
            section_structs: HashMap::new(),
            segment_structs: HashMap::new(),
            dl_handles: HashMap::new(),
            next_dl: 2,
            dl_error_addr: 0,
            dl_error: String::new(),
            dispatch_data: HashMap::new(),
            dispatch_data_empty: 0,
            dispatch_sources: HashMap::new(),
            source_f_handlers: HashSet::new(),
            tm_buf: 0,
            source_types: HashMap::new(),
            queue_specifics: HashMap::new(),
            queue_labels: HashMap::new(),
            io_objects: HashMap::new(),
            clock: MachClock::new(),
            stack_base: 0,
            stack_size: 0,
            progname: String::new(),
            argc: 0,
            argv: 0,
            mach_header: 0,
            rng: 0x2545_f491_4f6c_dd1d,
            strerror_buf: 0,
            progname_addr: 0,
            main_queue_specifics: HashMap::new(),
            cxx_class_typeinfo_vtable: 0,
            cxx_si_typeinfo_vtable: 0,
            cxx_vmi_typeinfo_vtable: 0,
            cxx_length_error_vtable: 0,
            attr_overrides: HashMap::new(),
        }
    }

    /// Record image section/segment tables for the
    /// getsectiondata family.
    pub fn set_image_layout(
        &mut self,
        sections: HashMap<(u64, String, String), (u64, u64)>,
        segments: HashMap<(u64, String), (u64, u64, u64, u32, u32)>,
    ) {
        self.sections = sections;
        self.segments = segments;
    }

    /// Record the flat + per-image export maps dlsym reads.
    pub fn set_dl_maps(
        &mut self,
        flat: HashMap<String, u64>,
        by_image: HashMap<String, HashMap<String, u64>>,
    ) {
        self.dl_flat = flat;
        self.dl_by_image = by_image;
    }

    /// Address of a bridge-owned C++ vtable symbol. The
    /// same symbol must resolve to the same address at
    /// every bind site: typeinfo identity (and therefore
    /// `__dynamic_cast`) compares vtable pointers. The
    /// returned address is the vtable symbol address
    /// (offset-to-top slot); fixup addends (+16) produce
    /// the address point stored in objects/typeinfos.
    fn cxx_vtable(&mut self, core: &mut BridgeCore, kind: CxxVtableKind) -> u64 {
        let slot = match kind {
            CxxVtableKind::ClassTypeInfo => &mut self.cxx_class_typeinfo_vtable,
            CxxVtableKind::SiTypeInfo => &mut self.cxx_si_typeinfo_vtable,
            CxxVtableKind::VmiTypeInfo => &mut self.cxx_vmi_typeinfo_vtable,
            CxxVtableKind::LengthError => &mut self.cxx_length_error_vtable,
        };
        if *slot != 0 {
            return *slot;
        }
        let noop = core.stub_addr(
            objc_runtime::direct::kind::C_FN,
            libsys_fn::NOOP_ZERO as u64,
        );
        let what = core.stub_addr(
            objc_runtime::direct::kind::C_FN,
            libsys_fn::WHAT_FN as u64,
        );
        let addr = core.data_alloc(128, 8);
        for i in 0..8u64 {
            core.write_u64(addr + 16 + i * 8, noop);
        }
        if matches!(kind, CxxVtableKind::LengthError) {
            // std::exception vtable: complete dtor, deleting
            // dtor, what().
            core.write_u64(addr + 32, what);
        }
        *slot = addr;
        addr
    }

    /// Address points of the three Itanium typeinfo
    /// vtables, allocating them on first use.
    fn cxx_typeinfo_address_points(&mut self, core: &mut BridgeCore) -> (u64, u64, u64) {
        (
            self.cxx_vtable(core, CxxVtableKind::ClassTypeInfo) + 16,
            self.cxx_vtable(core, CxxVtableKind::SiTypeInfo) + 16,
            self.cxx_vtable(core, CxxVtableKind::VmiTypeInfo) + 16,
        )
    }

    fn next_rand(&mut self) -> u64 {
        // xorshift64*; /dev/urandom seeds the first call.
        if self.rng == 0x2545_f491_4f6c_dd1d {
            if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
                let mut buf = [0u8; 8];
                if f.read_exact(&mut buf).is_ok() {
                    self.rng = u64::from_le_bytes(buf) | 1;
                }
            }
        }
        let mut x = self.rng;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.rng = x;
        x.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn fill_random(&mut self, out: &mut [u8]) {
        if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
            if f.read_exact(out).is_ok() {
                return;
            }
        }
        for chunk in out.chunks_mut(8) {
            let v = self.next_rand().to_le_bytes();
            chunk.copy_from_slice(&v[..chunk.len()]);
        }
    }

    // --- heap ---

    fn heap_alloc(&mut self, core: &BridgeCore, size: u64, align: u64) -> u64 {
        let size = size.max(16);
        let align = align.max(16).next_power_of_two();
        // First fit over free blocks.
        let mut best: Option<usize> = None;
        for (i, &(addr, block_size)) in self.heap_free.iter().enumerate() {
            let aligned = addr.div_ceil(align) * align;
            let front = aligned - addr;
            if front + size <= block_size {
                best = Some(i);
                break;
            }
        }
        if let Some(i) = best {
            let (addr, block_size) = self.heap_free.remove(i);
            let aligned = addr.div_ceil(align) * align;
            let front = aligned - addr;
            let used_total = front + size;
            let tail = block_size - used_total;
            if front >= 32 {
                self.heap_free.push((addr, front));
                self.heap_used.insert(aligned, (size, aligned, size));
            } else {
                self.heap_used.insert(aligned, (size, addr, used_total));
            }
            if tail >= 32 {
                self.heap_free.push((aligned + size, tail));
            } else if tail > 0 {
                let entry = self.heap_used.get_mut(&aligned).unwrap();
                entry.2 += tail;
            }
            return aligned;
        }
        let offset = self.heap_next.div_ceil(align) * align;
        let total = offset + size;
        if total > 256 * 1024 * 1024 {
            return 0;
        }
        self.heap_next = total.div_ceil(16) * 16;
        let addr = core.heap_base + offset;
        self.heap_used.insert(addr, (size, addr, size));
        addr
    }

    fn heap_free_block(&mut self, addr: u64) {
        if let Some((_, base, total)) = self.heap_used.remove(&addr) {
            self.heap_free.push((base, total));
            self.heap_free.sort();
            // Coalesce adjacent blocks.
            let mut merged: Vec<(u64, u64)> = Vec::with_capacity(self.heap_free.len());
            for (a, s) in self.heap_free.drain(..) {
                if let Some(last) = merged.last_mut() {
                    if last.0 + last.1 == a {
                        last.1 += s;
                        continue;
                    }
                }
                merged.push((a, s));
            }
            self.heap_free = merged;
        }
    }

    fn heap_size_of(&self, addr: u64) -> u64 {
        self.heap_used.get(&addr).map(|(size, _, _)| *size).unwrap_or(0)
    }

    fn set_errno(&mut self, core: &mut BridgeCore, errno: i32) {
        if self.errno_cell == 0 {
            self.errno_cell = core.data_alloc(8, 8);
        }
        core.write_bytes(self.errno_cell, &errno.to_le_bytes()).ok();
    }

    fn errno_addr(&mut self, core: &mut BridgeCore) -> u64 {
        if self.errno_cell == 0 {
            self.errno_cell = core.data_alloc(8, 8);
        }
        self.errno_cell
    }

    // --- environment ---

    fn ensure_environ(&mut self, core: &mut BridgeCore) -> u64 {
        if self.environ_slot != 0 {
            return self.environ_slot;
        }
        let mut entries: Vec<(String, String)> =
            self.env.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        entries.sort();
        let array = core.data_alloc((entries.len() + 1) * 8, 8);
        for (i, (k, v)) in entries.iter().enumerate() {
            let text = format!("{k}={v}");
            let addr = core.data_alloc(text.len() + 1, 1);
            let mut bytes = text.as_bytes().to_vec();
            bytes.push(0);
            core.write_bytes(addr, &bytes).ok();
            core.write_u64(array + (i as u64) * 8, addr);
        }
        core.write_u64(array + (entries.len() as u64) * 8, 0);
        self.envp_addr = array;
        self.environ_slot = core.data_alloc(8, 8);
        core.write_u64(self.environ_slot, array);
        self.environ_slot
    }

    /// Host-side read of one guest environment variable:
    /// the value `getenv` would return, or `None` when
    /// unset.
    pub fn env_value(&self, name: &str) -> Option<&str> {
        self.env.get(name).map(String::as_str)
    }

    fn env_value_addr(&mut self, core: &mut BridgeCore, name: &str) -> u64 {
        match self.env.get(name) {
            Some(value) => {
                let value = value.clone();
                let addr = core.data_alloc(value.len() + 1, 1);
                let mut bytes = value.as_bytes().to_vec();
                bytes.push(0);
                core.write_bytes(addr, &bytes).ok();
                addr
            }
            None => 0,
        }
    }

    // --- paths ---

    fn sandbox(&mut self) -> PathBuf {
        if let Some(dir) = &self.sandbox_dir {
            return dir.clone();
        }
        let base = sandbox_base();
        let _ = std::fs::create_dir_all(&base);
        // App container skeleton, as installd creates it:
        // HOME/Documents, Library/Preferences, tmp.
        for sub in [
            "var/mobile/Containers/Data/Application/GuestApp/Documents",
            "var/mobile/Containers/Data/Application/GuestApp/Library/Preferences",
            "var/mobile/Containers/Data/Application/GuestApp/tmp",
            "tmp",
        ] {
            let _ = std::fs::create_dir_all(base.join(sub));
        }
        self.sandbox_dir = Some(base.clone());
        base
    }

    /// Map resolved guest components to a host path:
    /// `/usr/...` and `/System/...` read from the guest
    /// system image when one is mounted (the image root
    /// holds `usr/` and `System/`), everything else lands
    /// in the sandbox. Returns (host path, under_system).
    fn host_for_components(
        sandbox: &PathBuf,
        system_root: &Option<PathBuf>,
        components: &[String],
    ) -> (PathBuf, bool) {
        if let Some(root) = system_root {
            if matches!(
                components.first().map(String::as_str),
                Some("usr" | "System")
            ) {
                let mut host = root.clone();
                for part in components {
                    host.push(part);
                }
                return (host, true);
            }
        }
        let mut host = sandbox.clone();
        for part in components {
            host.push(part);
        }
        (host, false)
    }

    /// Physically resolve a guest path against the guest
    /// filesystem view (sandbox + system image) with the
    /// darwin-kernel namei walk: `.` and `..` check their
    /// prefix (missing -> ENOENT, file -> ENOTDIR) and
    /// `..` after a symlink resolves against the target's
    /// directory. `..` at the guest root stays at the
    /// root, so resolution never escapes the sandbox or
    /// the system image. Relative paths root at the guest
    /// root (the process cwd this bridge reports).
    /// Returns (host path, under_system) or a Darwin errno.
    /// Infallible path resolution for callers that create
    /// or read best-effort (unix sockets, media assets):
    /// the checked symlink-aware resolution when it
    /// succeeds, else the lexical host mapping.
    pub(crate) fn resolve_path(&mut self, guest: &str) -> (PathBuf, bool) {
        if let Ok(resolved) = self.resolve_path_checked(guest, true) {
            return resolved;
        }
        let sandbox = self.sandbox();
        let components: Vec<String> = guest
            .split('/')
            .filter(|c| !c.is_empty() && *c != ".")
            .map(str::to_string)
            .collect();
        Self::host_for_components(&sandbox, &self.system_root.clone(), &components)
    }

    pub(crate) fn resolve_path_checked(
        &mut self,
        guest: &str,
        follow_final: bool,
    ) -> Result<(PathBuf, bool), i32> {
        use darwin_kernel::round5::{resolve_path5, PathNode5, ResolveOptions5};
        if guest.is_empty() {
            return Err(ENOENT);
        }
        let sandbox = self.sandbox();
        let system_root = self.system_root.clone();
        let absolute = if guest.starts_with('/') {
            guest.to_string()
        } else {
            format!("/{guest}")
        };
        let lookup = |guest_path: &str| -> Option<PathNode5> {
            let components: Vec<String> = guest_path
                .split('/')
                .filter(|c| !c.is_empty())
                .map(str::to_string)
                .collect();
            let (host, _) = Self::host_for_components(&sandbox, &system_root, &components);
            let meta = std::fs::symlink_metadata(&host).ok()?;
            if meta.file_type().is_symlink() {
                let target = std::fs::read_link(&host).ok()?;
                // A host-absolute target inside a guest root
                // names that guest path; any other target is
                // guest path text as stored.
                let text = if let Ok(rel) = target.strip_prefix(&sandbox) {
                    format!("/{}", rel.to_string_lossy())
                } else if let Some(root) = &system_root {
                    match target.strip_prefix(root) {
                        Ok(rel) => format!("/{}", rel.to_string_lossy()),
                        Err(_) => target.to_string_lossy().to_string(),
                    }
                } else {
                    target.to_string_lossy().to_string()
                };
                Some(PathNode5::Symlink(text))
            } else if meta.is_dir() {
                Some(PathNode5::Directory)
            } else {
                Some(PathNode5::File)
            }
        };
        let options = if follow_final {
            ResolveOptions5::lookup()
        } else {
            ResolveOptions5::no_follow_final()
        };
        let resolved = resolve_path5(&absolute, options, &lookup).map_err(|err| match err {
            darwin_kernel::DarwinError::SystemCall { errno, .. } => errno,
            _ => EIO,
        })?;
        let components: Vec<String> = resolved
            .split('/')
            .filter(|c| !c.is_empty())
            .map(str::to_string)
            .collect();
        Ok(Self::host_for_components(
            &sandbox,
            &system_root,
            &components,
        ))
    }

    /// Guest path for a resolved host path (realpath):
    /// system paths strip the image root, sandbox paths
    /// strip the sandbox root, so the result names the
    /// same file in the guest view.
    fn guest_path_for(&self, host: &PathBuf, under_system: bool) -> String {
        if under_system {
            if let Some(root) = &self.system_root {
                if let Ok(rel) = host.strip_prefix(root) {
                    return format!("/{}", rel.to_string_lossy());
                }
            }
        }
        let sandbox = self.sandbox_dir.clone().unwrap_or_else(sandbox_base);
        if let Ok(rel) = host.strip_prefix(&sandbox) {
            let rel = rel.to_string_lossy();
            return if rel.is_empty() {
                "/".to_string()
            } else {
                format!("/{rel}")
            };
        }
        host.to_string_lossy().to_string()
    }

    // --- stdio files ---

    fn ensure_files(&mut self, core: &mut BridgeCore) {
        if self.stdout_file != 0 {
            return;
        }
        let make = |core: &mut BridgeCore, fd: i32| {
            let addr = core.data_alloc(64, 8);
            core.write_bytes(addr, &fd.to_le_bytes()).ok();
            core.write_u64(addr + 8, 0x4649_4c45); // "FILE"
            addr
        };
        self.stdout_file = make(core, 1);
        self.stderr_file = make(core, 2);
        self.stdin_file = make(core, 0);
        self.files.insert(self.stdout_file, 1);
        self.files.insert(self.stderr_file, 2);
        self.files.insert(self.stdin_file, 0);
        self.fds.insert(0, Fd::Stdin);
        self.fds.insert(1, Fd::Stdout);
        self.fds.insert(2, Fd::Stderr);
    }

    fn file_for_fd(&mut self, core: &mut BridgeCore, fd: i32) -> u64 {
        self.ensure_files(core);
        if let Some((&addr, _)) = self.files.iter().find(|(_, &f)| f == fd) {
            return addr;
        }
        let addr = core.data_alloc(64, 8);
        core.write_bytes(addr, &fd.to_le_bytes()).ok();
        core.write_u64(addr + 8, 0x4649_4c45);
        self.files.insert(addr, fd);
        addr
    }

    fn write_stdout(&mut self, log_lines: &mut Vec<String>, bytes: &[u8], stderr: bool) {
        let text = String::from_utf8_lossy(bytes);
        let partial = if stderr {
            &mut self.stderr_partial
        } else {
            &mut self.stdout_partial
        };
        partial.push_str(&text);
        while let Some(pos) = partial.find('\n') {
            let line: String = partial.drain(..=pos).collect();
            log_lines.push(line.trim_end_matches('\n').to_string());
        }
    }

    pub(crate) fn flush_partials(&mut self, log_lines: &mut Vec<String>) {
        if !self.stdout_partial.is_empty() {
            let line = std::mem::take(&mut self.stdout_partial);
            log_lines.push(line);
        }
        if !self.stderr_partial.is_empty() {
            let line = std::mem::take(&mut self.stderr_partial);
            log_lines.push(line);
        }
    }

    // --- fd IO ---

    fn fd_write(&mut self, log_lines: &mut Vec<String>, fd: i32, bytes: &[u8]) -> i64 {
        match self.fd_write_errno(log_lines, fd, bytes) {
            Ok(n) => n as i64,
            Err(_) => -1,
        }
    }

    /// `fd_write` with the errno kept: a pipe write with no
    /// readers left is EPIPE, not a plain failure.
    fn fd_write_errno(
        &mut self,
        log_lines: &mut Vec<String>,
        fd: i32,
        bytes: &[u8],
    ) -> Result<usize, i32> {
        if self.closed_fds.contains(&fd) {
            return Err(EBADF);
        }
        if let Some(Fd::Socket(sock)) = self.fds.get(&fd) {
            let sock = Rc::clone(sock);
            return sock.borrow_mut().send(bytes, 0);
        }
        match self.fds.get_mut(&fd) {
            Some(Fd::Stdout) => {
                self.write_stdout(log_lines, bytes, false);
                Ok(bytes.len())
            }
            Some(Fd::Stderr) => {
                self.write_stdout(log_lines, bytes, true);
                Ok(bytes.len())
            }
            Some(Fd::File(file)) => file.write(bytes).map_err(|e| errno_of(&e)),
            Some(Fd::PipeWrite(id)) => {
                let id = *id;
                match self.pipes.get_mut(&id) {
                    Some(pipe) => {
                        if pipe.readers == 0 && !bytes.is_empty() {
                            return Err(EPIPE);
                        }
                        pipe.buf.extend(bytes.iter().copied());
                        Ok(bytes.len())
                    }
                    None => Err(EBADF),
                }
            }
            _ => Err(EBADF),
        }
    }

    fn fd_read(&mut self, fd: i32, out: &mut [u8]) -> i64 {
        match self.fd_read_errno(fd, out) {
            Ok(n) => n as i64,
            Err(_) => -1,
        }
    }

    /// `fd_read` with the errno kept: an empty nonblocking
    /// pipe read with a writer still open is EAGAIN; with
    /// no writer left it is EOF, like a blocking read.
    fn fd_read_errno(&mut self, fd: i32, out: &mut [u8]) -> Result<usize, i32> {
        if self.closed_fds.contains(&fd) {
            return Err(EBADF);
        }
        if let Some(Fd::Socket(sock)) = self.fds.get(&fd) {
            let sock = Rc::clone(sock);
            return sock.borrow_mut().recv(out, 0).map(|(n, _)| n);
        }
        match self.fds.get_mut(&fd) {
            Some(Fd::Stdin) => Ok(0),
            Some(Fd::File(file)) => file.read(out).map_err(|e| errno_of(&e)),
            Some(Fd::PipeRead(id)) => {
                let id = *id;
                let nonblock =
                    self.fd_flags.get(&fd).map(|f| f.nonblock).unwrap_or(false);
                match self.pipes.get_mut(&id) {
                    Some(pipe) => {
                        if pipe.buf.is_empty() && !out.is_empty() {
                            if pipe.writers == 0 {
                                return Ok(0);
                            }
                            if nonblock {
                                return Err(EAGAIN);
                            }
                            return Ok(0);
                        }
                        let n = pipe.buf.len().min(out.len());
                        for slot in out.iter_mut().take(n) {
                            *slot = pipe.buf.pop_front().unwrap();
                        }
                        Ok(n)
                    }
                    None => Err(EBADF),
                }
            }
            _ => Err(EBADF),
        }
    }

    fn alloc_fd(&mut self, fd: Fd) -> i32 {
        // Skip numbers a dup2/dup3 claimed ahead of the
        // counter, so an allocation never overwrites a live
        // descriptor.
        while self.fds.contains_key(&self.next_fd) {
            self.next_fd += 1;
        }
        let id = self.next_fd;
        self.next_fd += 1;
        self.fds.insert(id, fd);
        id
    }

    /// Clone the kind behind `fd` for a dup-family call,
    /// counting the new holder of a pipe end. None when
    /// `fd` is not open or a file cannot be cloned.
    fn clone_fd_kind(&mut self, fd: i32) -> Option<Fd> {
        let cloned = match self.fds.get(&fd) {
            Some(Fd::File(file)) => file.try_clone().ok().map(Fd::File),
            Some(Fd::Dir(p)) => Some(Fd::Dir(p.clone())),
            Some(Fd::Stdout) => Some(Fd::Stdout),
            Some(Fd::Stderr) => Some(Fd::Stderr),
            Some(Fd::Stdin) => Some(Fd::Stdin),
            Some(Fd::PipeRead(id)) => Some(Fd::PipeRead(*id)),
            Some(Fd::PipeWrite(id)) => Some(Fd::PipeWrite(*id)),
            Some(Fd::Socket(sock)) => Some(Fd::Socket(Rc::clone(sock))),
            Some(Fd::Kqueue(kq)) => Some(Fd::Kqueue(Rc::clone(kq))),
            None => None,
        }?;
        self.retain_fd_kind(&cloned);
        Some(cloned)
    }

    fn retain_fd_kind(&mut self, kind: &Fd) {
        match kind {
            Fd::PipeRead(id) => {
                if let Some(pipe) = self.pipes.get_mut(id) {
                    pipe.readers += 1;
                }
            }
            Fd::PipeWrite(id) => {
                if let Some(pipe) = self.pipes.get_mut(id) {
                    pipe.writers += 1;
                }
            }
            _ => {}
        }
    }

    /// Drop descriptor `fd`'s hold: its pipe-end count and
    /// its flags. The caller removes the table entry.
    fn release_fd(&mut self, fd: i32) {
        if let Some(kind) = self.fds.get(&fd) {
            match kind {
                Fd::PipeRead(id) => {
                    let id = *id;
                    if let Some(pipe) = self.pipes.get_mut(&id) {
                        pipe.readers = pipe.readers.saturating_sub(1);
                    }
                }
                Fd::PipeWrite(id) => {
                    let id = *id;
                    if let Some(pipe) = self.pipes.get_mut(&id) {
                        pipe.writers = pipe.writers.saturating_sub(1);
                    }
                }
                _ => {}
            }
        }
        self.fd_flags.remove(&fd);
    }

    /// Install `kind` at `to`, closing whatever `to` held.
    /// Flags for the new descriptor come from `flags`; the
    /// caller composes them (dup clears the descriptor
    /// flags, dup3 takes them from its argument).
    fn install_fd(&mut self, to: i32, kind: Fd, flags: FdFlags) {
        self.release_fd(to);
        self.fds.insert(to, kind);
        self.fd_flags.insert(to, flags);
        self.closed_fds.remove(&to);
    }
}

const ENOENT: i32 = 2;
const EFAULT: i32 = 14;
const ENOTSUP: i32 = 45;
const ENAMETOOLONG: i32 = 63;
const EIO: i32 = 5;
const EBADF: i32 = 9;
const ENOMEM: i32 = 12;
const EACCES: i32 = 13;
const EEXIST: i32 = 17;
const ENOTDIR: i32 = 20;
const EISDIR: i32 = 21;
const EINVAL: i32 = 22;
const ENOTTY: i32 = 25;
const EROFS: i32 = 30;
const EPIPE: i32 = 32;
const EAGAIN: i32 = 35;
const ENOSYS: i32 = 78;
const ENOTEMPTY: i32 = 66;
const ELOOP: i32 = 62;

fn read_cstr_lossy(core: &BridgeCore, addr: u64) -> String {
    if addr == 0 {
        return String::new();
    }
    core.read_cstr(addr).unwrap_or_default()
}

/// Read raw bytes up to `limit` or a NUL byte, whichever
/// comes first. Unlike `read_cstr_lossy` this never reads
/// past `limit` and never validates UTF-8: `strncmp`
/// callers pass non-terminated StringRef buffers (the
/// Swift demangler compares module names this way), and
/// reading past the limit into arena garbage made equal
/// strings compare unequal.
fn read_cstr_bytes(core: &BridgeCore, addr: u64, limit: usize) -> Vec<u8> {
    let mut out = Vec::new();
    if addr == 0 {
        return out;
    }
    while out.len() < limit {
        let want = (limit - out.len()).min(64);
        let chunk = match core.read_bytes(addr + out.len() as u64, want) {
            Ok(chunk) => chunk,
            Err(_) => break,
        };
        for &b in &chunk {
            if b == 0 {
                return out;
            }
            out.push(b);
        }
        if chunk.len() < want {
            break;
        }
    }
    out
}

fn guest_byte(core: &BridgeCore, addr: u64) -> u8 {
    core.read_bytes(addr, 1).map(|b| b[0]).unwrap_or(0)
}

fn write_cstr(core: &mut BridgeCore, addr: u64, text: &str, max: usize) -> usize {
    let bytes = text.as_bytes();
    let n = bytes.len().min(max.saturating_sub(1));
    if max > 0 {
        core.write_bytes(addr, &bytes[..n]).ok();
        core.write_bytes(addr + n as u64, &[0]).ok();
    }
    bytes.len()
}

fn guest_bytes(core: &BridgeCore, addr: u64, len: usize) -> Vec<u8> {
    if addr == 0 || len == 0 {
        return Vec::new();
    }
    core.read_bytes(addr, len).unwrap_or_default()
}

fn put_bytes(core: &mut BridgeCore, addr: u64, bytes: &[u8]) {
    if addr != 0 && !bytes.is_empty() {
        core.write_bytes(addr, bytes).ok();
    }
}

fn rd_u64(core: &BridgeCore, addr: u64) -> Option<u64> {
    if addr == 0 {
        None
    } else {
        core.read_u64(addr).ok()
    }
}

fn rd_i64(core: &BridgeCore, addr: u64) -> Option<i64> {
    rd_u64(core, addr).map(|v| v as i64)
}

fn rd_u32(core: &BridgeCore, addr: u64) -> Option<u32> {
    if addr == 0 {
        return None;
    }
    let b = core.read_bytes(addr, 4).ok()?;
    let arr: [u8; 4] = b.try_into().ok()?;
    Some(u32::from_le_bytes(arr))
}

fn typeinfo_name(core: &BridgeCore, ti: u64) -> Option<String> {
    let name_ptr = rd_u64(core, ti.wrapping_add(8))?;
    if name_ptr == 0 {
        return None;
    }
    let name = core.read_cstr(name_ptr).ok()?;
    let name = name.strip_prefix('*').unwrap_or(&name).to_string();
    if name.is_empty() {
        None
    } else {
        Some(name)
    }
}

fn typeinfo_equal(core: &BridgeCore, a: u64, b: u64) -> bool {
    if a == b {
        return a != 0;
    }
    if a == 0 || b == 0 {
        return false;
    }
    match (typeinfo_name(core, a), typeinfo_name(core, b)) {
        (Some(x), Some(y)) => x == y,
        _ => false,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TypeInfoKind {
    Plain,
    Si,
    Vmi,
}

fn typeinfo_kind(
    core: &BridgeCore,
    ti: u64,
    class_ap: u64,
    si_ap: u64,
    vmi_ap: u64,
) -> TypeInfoKind {
    let Some(vptr) = rd_u64(core, ti) else {
        return TypeInfoKind::Plain;
    };
    if vptr == si_ap {
        return TypeInfoKind::Si;
    }
    if vptr == vmi_ap {
        return TypeInfoKind::Vmi;
    }
    if vptr == class_ap {
        return TypeInfoKind::Plain;
    }
    if let Some(word) = rd_u64(core, ti.wrapping_add(16)) {
        let flags = (word & 0xffff_ffff) as u32;
        let count = (word >> 32) as u32;
        if flags <= 3
            && (1..=512).contains(&count)
            && rd_u64(core, ti.wrapping_add(24))
                .map(|b| b != 0)
                .unwrap_or(false)
        {
            return TypeInfoKind::Vmi;
        }
        if word != 0 && rd_u64(core, word).is_some() && typeinfo_name(core, word).is_some() {
            return TypeInfoKind::Si;
        }
    }
    TypeInfoKind::Plain
}

struct CastSearch {
    found: Vec<(i64, bool)>,
    visited_virtual: HashMap<u64, i64>,
    steps: usize,
}

#[allow(clippy::too_many_arguments)]
fn search_cast(
    core: &BridgeCore,
    ti: u64,
    offset: i64,
    public: bool,
    dynamic_vptr: u64,
    dst: u64,
    class_ap: u64,
    si_ap: u64,
    vmi_ap: u64,
    search: &mut CastSearch,
) {
    if search.steps >= 4096 {
        return;
    }
    search.steps += 1;
    if typeinfo_equal(core, ti, dst) {
        search.found.push((offset, public));
    }
    match typeinfo_kind(core, ti, class_ap, si_ap, vmi_ap) {
        TypeInfoKind::Plain => {}
        TypeInfoKind::Si => {
            if let Some(base) = rd_u64(core, ti.wrapping_add(16)) {
                if base != 0 {
                    search_cast(
                        core,
                        base,
                        offset,
                        public,
                        dynamic_vptr,
                        dst,
                        class_ap,
                        si_ap,
                        vmi_ap,
                        search,
                    );
                }
            }
        }
        TypeInfoKind::Vmi => {
            let count = rd_u32(core, ti.wrapping_add(20)).unwrap_or(0).min(512);
            for i in 0..count {
                let entry = ti.wrapping_add(24 + (i as u64) * 16);
                let Some(base) = rd_u64(core, entry) else {
                    continue;
                };
                if base == 0 {
                    continue;
                }
                let of = rd_i64(core, entry.wrapping_add(8)).unwrap_or(0);
                let flags = (of & 0xff) as u64;
                let is_virtual = flags & 1 != 0;
                let is_public = flags & 2 != 0;
                let raw_offset = of >> 8;
                let sub_offset = if is_virtual {
                    if let Some(&existing) = search.visited_virtual.get(&base) {
                        existing
                    } else {
                        let vbase = rd_i64(
                            core,
                            dynamic_vptr.wrapping_add(raw_offset as u64),
                        )
                        .unwrap_or(0);
                        search.visited_virtual.insert(base, vbase);
                        vbase
                    }
                } else {
                    offset.wrapping_add(raw_offset)
                };
                search_cast(
                    core,
                    base,
                    sub_offset,
                    public && is_public,
                    dynamic_vptr,
                    dst,
                    class_ap,
                    si_ap,
                    vmi_ap,
                    search,
                );
                if search.steps >= 4096 {
                    return;
                }
            }
        }
    }
}

/// Itanium `__dynamic_cast`: return the `dst_type`
/// subobject of the most-derived object containing
/// `static_ptr`, or 0 when the cast is invalid. The
/// dynamic type comes from the vtable RTTI, so a cast
/// issued during base-class construction (construction
/// vtable RTTI = the base type) correctly fails for a
/// derived destination.
fn dynamic_cast(
    core: &BridgeCore,
    static_ptr: u64,
    src_type: u64,
    dst_type: u64,
    _src2dst_offset: i64,
    class_ap: u64,
    si_ap: u64,
    vmi_ap: u64,
) -> u64 {
    if static_ptr == 0 || src_type == 0 || dst_type == 0 {
        return 0;
    }
    let Some(vptr) = rd_u64(core, static_ptr) else {
        return 0;
    };
    if vptr == 0 {
        return 0;
    }
    let offset_to_top = rd_i64(core, vptr.wrapping_sub(16)).unwrap_or(0);
    let dynamic_ptr = static_ptr.wrapping_add(offset_to_top as u64);
    let Some(dynamic_type) = rd_u64(core, vptr.wrapping_sub(8)) else {
        return 0;
    };
    if dynamic_type == 0 {
        return 0;
    }
    if typeinfo_equal(core, dynamic_type, dst_type) {
        return dynamic_ptr;
    }
    let dynamic_vptr = rd_u64(core, dynamic_ptr).unwrap_or(vptr);
    let mut search = CastSearch {
        found: Vec::new(),
        visited_virtual: HashMap::new(),
        steps: 0,
    };
    search_cast(
        core,
        dynamic_type,
        0,
        true,
        dynamic_vptr,
        dst_type,
        class_ap,
        si_ap,
        vmi_ap,
        &mut search,
    );
    let mut offsets: Vec<i64> = Vec::new();
    for (off, public) in search.found {
        if public && !offsets.contains(&off) {
            offsets.push(off);
        }
    }
    if offsets.len() == 1 {
        dynamic_ptr.wrapping_add(offsets[0] as u64)
    } else {
        0
    }
}

/// Data symbols the bridge owns (FILE* slots, dispatch
/// constants, address constants). Called from
/// resolve_hle_symbol before the bulk fallback.
pub fn data_symbol(core: &mut BridgeCore, state: &mut HleState, name: &str) -> Option<u64> {
    let libsys = &mut state.libsys;
    match name {
        "___stdoutp" => {
            libsys.ensure_files(core);
            let slot = core.data_alloc(8, 8);
            core.write_u64(slot, libsys.stdout_file);
            Some(slot)
        }
        "___stderrp" => {
            libsys.ensure_files(core);
            let slot = core.data_alloc(8, 8);
            core.write_u64(slot, libsys.stderr_file);
            Some(slot)
        }
        "___stdinp" => {
            libsys.ensure_files(core);
            let slot = core.data_alloc(8, 8);
            core.write_u64(slot, libsys.stdin_file);
            Some(slot)
        }
        "_environ" => Some(libsys.ensure_environ(core)),
        "__dispatch_data_empty" => {
            if libsys.dispatch_data_empty == 0 {
                let addr = core.data_alloc(32, 8);
                libsys.dispatch_data.insert(addr, Vec::new());
                libsys.dispatch_data_empty = addr;
            }
            Some(libsys.dispatch_data_empty)
        }
        "__dispatch_queue_attr_concurrent" => {
            let addr = core.data_alloc(8, 8);
            core.write_u64(addr, 1);
            Some(addr)
        }
        "__dispatch_data_destructor_free" => Some(core.stub_addr(
            objc_runtime::direct::kind::C_FN,
            libsys_fn::DISPATCH_DATA_DESTRUCTOR_FREE as u64,
        )),
        "__dispatch_data_destructor_munmap" => Some(core.stub_addr(
            objc_runtime::direct::kind::C_FN,
            libsys_fn::DISPATCH_DATA_DESTRUCTOR_MUNMAP as u64,
        )),
        "__dispatch_source_type_data_add"
        | "__dispatch_source_type_data_or"
        | "__dispatch_source_type_mach_recv"
        | "__dispatch_source_type_mach_send"
        | "__dispatch_source_type_proc"
        | "__dispatch_source_type_read"
        | "__dispatch_source_type_signal"
        | "__dispatch_source_type_timer"
        | "__dispatch_source_type_vnode"
        | "__dispatch_source_type_write"
        | "__dispatch_source_type_memorypressure" => {
            let addr = core.data_alloc(8, 8);
            let kind_name: &'static str = match name {
                "__dispatch_source_type_timer" => "timer",
                "__dispatch_source_type_read" => "read",
                "__dispatch_source_type_write" => "write",
                "__dispatch_source_type_signal" => "signal",
                "__dispatch_source_type_proc" => "proc",
                "__dispatch_source_type_vnode" => "vnode",
                "__dispatch_source_type_data_add" => "data_add",
                "__dispatch_source_type_data_or" => "data_or",
                "__dispatch_source_type_mach_recv" => "mach_recv",
                "__dispatch_source_type_mach_send" => "mach_send",
                _ => "memorypressure",
            };
            libsys.source_types.insert(addr, kind_name);
            Some(addr)
        }
        "_in6addr_any" => Some(core.data_slot(&[0u8; 16])),
        "_in6addr_loopback" => {
            let mut b = [0u8; 16];
            b[15] = 1;
            Some(core.data_slot(&b))
        }
        "_in6addr_linklocal_allnodes" => {
            let mut b = [0u8; 16];
            b[0] = 0xff;
            b[1] = 0x02;
            b[15] = 1;
            Some(core.data_slot(&b))
        }
        "_in6addr_linklocal_allrouters" => {
            let mut b = [0u8; 16];
            b[0] = 0xff;
            b[1] = 0x02;
            b[15] = 2;
            Some(core.data_slot(&b))
        }
        "_in6addr_nodelocal_allnodes" => {
            let mut b = [0u8; 16];
            b[0] = 0xff;
            b[1] = 0x01;
            b[15] = 1;
            Some(core.data_slot(&b))
        }
        "_kCMTimeZero" => Some(core.data_slot(&cmtime_bytes(0, 0, 1, 0))),
        "_kCMTimeInvalid" => Some(core.data_slot(&cmtime_bytes(0, 0, 0, 0))),
        "_kCMTimePositiveInfinity" => Some(core.data_slot(&cmtime_bytes(0, 0, 5, 0))),
        "_kCMTimeNegativeInfinity" => Some(core.data_slot(&cmtime_bytes(0, 0, 9, 0))),
        "_kCMTimeIndefinite" => Some(core.data_slot(&cmtime_bytes(0, 0, 17, 0))),
        "_kCMTimeRangeZero" => {
            let mut b = cmtime_bytes(0, 0, 1, 0).to_vec();
            b.extend_from_slice(&cmtime_bytes(0, 0, 1, 0));
            Some(core.data_slot(&b))
        }
        "_kCMTimeRangeInvalid" => Some(core.data_slot(&[0u8; 48])),
        "__swift_FORCE_LOAD_$_swiftFoundation" | "__swift_FORCE_LOAD_$_swiftContacts" => {
            Some(core.data_slot(&[1u8]))
        }
        "__mh_execute_header" => {
            if libsys.mach_header != 0 {
                Some(libsys.mach_header)
            } else {
                None
            }
        }
        "_mach_task_self_" => Some(core.data_slot(&1u64.to_le_bytes())),
        "_vm_page_size" => Some(core.data_slot(&16384u64.to_le_bytes())),
        "_timezone" => Some(core.data_slot(&0u64.to_le_bytes())),
        "_tzname" => {
            let utc = core.data_alloc(4, 1);
            write_cstr(core, utc, "UTC", 4);
            let array = core.data_alloc(16, 8);
            core.write_u64(array, utc);
            core.write_u64(array + 8, utc);
            Some(array)
        }
        "___progname" => {
            let name = if libsys.progname.is_empty() {
                "GuestApp".to_string()
            } else {
                libsys.progname.clone()
            };
            let cstr = core.data_alloc(name.len() + 1, 1);
            write_cstr(core, cstr, &name, name.len() + 1);
            let slot = core.data_alloc(8, 8);
            core.write_u64(slot, cstr);
            Some(slot)
        }
        "__DefaultRuneLocale" => Some(core.data_alloc(256, 8)),
        "___mb_cur_max" => Some(core.data_slot(&4u32.to_le_bytes())),
        "__ZTVN10__cxxabiv117__class_type_infoE" => {
            Some(libsys.cxx_vtable(core, CxxVtableKind::ClassTypeInfo))
        }
        "__ZTVN10__cxxabiv120__si_class_type_infoE" => {
            Some(libsys.cxx_vtable(core, CxxVtableKind::SiTypeInfo))
        }
        "__ZTVN10__cxxabiv121__vmi_class_type_infoE" => {
            Some(libsys.cxx_vtable(core, CxxVtableKind::VmiTypeInfo))
        }
        "__ZTVSt12length_error" => {
            Some(libsys.cxx_vtable(core, CxxVtableKind::LengthError))
        }
        "__ZTISt12length_error" | "__ZTISt20bad_array_new_length" => {
            Some(core.data_alloc(64, 8))
        }
        _ => None,
    }
}

fn cmtime_bytes(value: i64, timescale: i32, flags: u32, epoch: i64) -> [u8; 24] {
    let mut b = [0u8; 24];
    b[0..8].copy_from_slice(&value.to_le_bytes());
    b[8..12].copy_from_slice(&timescale.to_le_bytes());
    b[12..16].copy_from_slice(&flags.to_le_bytes());
    b[16..24].copy_from_slice(&epoch.to_le_bytes());
    b
}

impl LibSysState {
    /// Drain atexit handlers in LIFO order for the launch
    /// exit path.
    pub(crate) fn take_atexit(&mut self) -> Vec<(u64, u64)> {
        let mut handlers = std::mem::take(&mut self.atexit_handlers);
        handlers.reverse();
        handlers
    }
}

fn ret(gate: &mut DirectGate, value: u64) {
    gate.x[0] = value;
}

fn ret_i64(gate: &mut DirectGate, value: i64) {
    gate.x[0] = value as u64;
}

fn ret_f64(gate: &mut DirectGate, value: f64) {
    gate.v[0] = value.to_bits() as u128;
}

fn ret_f32(gate: &mut DirectGate, value: f32) {
    gate.v[0] = value.to_bits() as u128;
}

fn arg_f64(gate: &DirectGate, i: usize) -> f64 {
    f64::from_bits(gate.v[i] as u64)
}

fn arg_f32(gate: &DirectGate, i: usize) -> f32 {
    f32::from_bits(gate.v[i] as u32)
}

fn fail(core: &mut BridgeCore, state: &mut HleState, gate: &mut DirectGate, errno: i32) {
    state.libsys.set_errno(core, errno);
    gate.x[0] = u64::MAX;
}

fn exit_guest(
    state: &mut HleState,
    core: &BridgeCore,
    gate: &mut DirectGate,
    code: u64,
    skip_atexit: bool,
) {
    state.libsys.exit_code = Some(code);
    state.libsys.exit_skip_atexit = skip_atexit;
    gate.x[0] = code;
    if core.abort_lr != 0 {
        gate.lr = core.abort_lr;
    }
}

fn now_realtime() -> (i64, i64) {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => (d.as_secs() as i64, d.subsec_nanos() as i64),
        Err(_) => (0, 0),
    }
}

fn fill_stat(core: &mut BridgeCore, addr: u64, meta: &std::fs::Metadata) {
    use std::os::unix::fs::MetadataExt;
    let mut b = [0u8; 144];
    b[0..4].copy_from_slice(&(meta.dev() as u32).to_le_bytes());
    b[4..6].copy_from_slice(&(meta.mode() as u16).to_le_bytes());
    b[6..8].copy_from_slice(&(meta.nlink() as u16).to_le_bytes());
    b[8..16].copy_from_slice(&meta.ino().to_le_bytes());
    b[16..20].copy_from_slice(&meta.uid().to_le_bytes());
    b[20..24].copy_from_slice(&meta.gid().to_le_bytes());
    b[24..28].copy_from_slice(&(meta.rdev() as u32).to_le_bytes());
    let times = [
        (meta.atime(), meta.atime_nsec()),
        (meta.mtime(), meta.mtime_nsec()),
        (meta.ctime(), meta.ctime_nsec()),
        (meta.mtime(), meta.mtime_nsec()),
    ];
    for (i, (sec, nsec)) in times.iter().enumerate() {
        let off = 32 + i * 16;
        b[off..off + 8].copy_from_slice(&sec.to_le_bytes());
        b[off + 8..off + 16].copy_from_slice(&nsec.to_le_bytes());
    }
    b[96..104].copy_from_slice(&(meta.len() as i64).to_le_bytes());
    b[104..112].copy_from_slice(&(meta.blocks() as i64).to_le_bytes());
    b[112..116].copy_from_slice(&4096i32.to_le_bytes());
    put_bytes(core, addr, &b);
}

fn errno_of(err: &std::io::Error) -> i32 {
    use std::io::ErrorKind;
    match err.kind() {
        ErrorKind::NotFound => ENOENT,
        ErrorKind::PermissionDenied => EACCES,
        ErrorKind::AlreadyExists => EEXIST,
        ErrorKind::InvalidInput => EINVAL,
        ErrorKind::NotADirectory => ENOTDIR,
        ErrorKind::IsADirectory => EISDIR,
        ErrorKind::DirectoryNotEmpty => ENOTEMPTY,
        _ => match err.raw_os_error() {
            // Host errnos that share Darwin's numbering for
            // the path-classification cases.
            Some(2) => ENOENT,
            Some(20) => ENOTDIR,
            Some(40) => ELOOP,
            _ => EIO,
        },
    }
}

/// Open a guest path. Returns the fd or a Darwin errno.
fn open_guest_path(
    state: &mut HleState,
    guest: &str,
    flags: u32,
) -> Result<i32, i32> {
    // O_NOFOLLOW (0x100) leaves a final symlink unfollowed
    // and fails ELOOP on it, as the kernel does.
    let nofollow = flags & 0x100 != 0;
    let (host, under_system) = state.libsys.resolve_path_checked(guest, !nofollow)?;
    if nofollow
        && std::fs::symlink_metadata(&host)
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(false)
    {
        return Err(ELOOP);
    }
    state.libsys.open_paths.push(guest.to_string());
    let access = flags & 0x3;
    let write_intent = access != 0 || flags & 0x400 != 0 || flags & 0x200 != 0;
    if under_system && write_intent {
        return Err(EROFS);
    }
    let want_dir = flags & 0x100000 != 0;
    let meta = std::fs::metadata(&host);
    if want_dir || matches!(&meta, Ok(m) if m.is_dir()) {
        match meta {
            Ok(m) if m.is_dir() => {
                if write_intent {
                    return Err(EISDIR);
                }
                return Ok(state.libsys.alloc_fd(Fd::Dir(host)));
            }
            Ok(_) => return Err(ENOTDIR),
            Err(e) => return Err(errno_of(&e)),
        }
    }
    let mut opts = std::fs::OpenOptions::new();
    match access {
        1 => {
            opts.write(true);
        }
        2 => {
            opts.read(true).write(true);
        }
        _ => {
            opts.read(true);
        }
    }
    if flags & 0x200 != 0 {
        if flags & 0x800 != 0 {
            opts.create_new(true);
        } else {
            opts.create(true);
        }
    }
    if flags & 0x400 != 0 {
        opts.truncate(true);
    }
    if flags & 0x8 != 0 {
        opts.append(true);
    }
    match opts.open(&host) {
        Ok(file) => Ok(state.libsys.alloc_fd(Fd::File(file))),
        Err(e) => Err(errno_of(&e)),
    }
}

fn fd_meta(state: &HleState, fd: i32) -> Option<std::fs::Metadata> {
    match state.libsys.fds.get(&fd) {
        Some(Fd::File(file)) => file.metadata().ok(),
        Some(Fd::Dir(path)) => std::fs::metadata(path).ok(),
        Some(Fd::Stdout) | Some(Fd::Stderr) | Some(Fd::Stdin) => {
            std::fs::metadata("/dev/null").ok()
        }
        _ => None,
    }
}

/// `setattrlist` / `fsetattrlist` / `setattrlistat`
/// against the host filesystem. Validation,
/// authorization, and planning run in darwin-kernel's
/// XNU-semantics core (`setattrlist::plan_setattr`);
/// this bridge resolves the target, reads its current
/// attributes (mode and times from the host file,
/// owner/group/flags from the override store, since
/// the host cannot hold them), and applies the plan:
/// times first, then mode, then the override store, so
/// a host failure leaves the least partial state. The
/// guest owner defaults to `mobile` (501:20) in the
/// sandbox and root (0:0) under the system image.
fn setattrlist_guest(
    state: &mut HleState,
    core: &BridgeCore,
    index: u32,
    x: &[u64],
) -> Result<(), i32> {
    use darwin_kernel::files::FileAttrs;
    use darwin_kernel::setattrlist::{
        plan_setattr, AttrList, GuestCred, FSOPT_NOFOLLOW,
    };
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    // Argument positions differ per entry point.
    let (alist_at, buf_at, size_at, options_at) = match index {
        libsys_fn::SETATTRLISTAT => (2usize, 3usize, 4usize, 5usize),
        _ => (1usize, 2usize, 3usize, 4usize),
    };
    let options = x[options_at] as u32;
    let buf_size = x[size_at] as usize;

    // Resolve and hold the target first, as XNU does:
    // lookup errors beat a bad attrlist pointer. The
    // held target is the host path plus, for the fd
    // form, the descriptor itself (re-looked-up at
    // apply time so the borrow stays short).
    let raw_path = match index {
        libsys_fn::SETATTRLISTAT => read_setattr_path(core, x[1])?,
        libsys_fn::SETATTRLIST => read_setattr_path(core, x[0])?,
        _ => String::new(),
    };
    let mut held_fd: Option<i32> = None;
    let (host, under_system) = match index {
        libsys_fn::FSETATTRLIST => {
            let fd = x[0] as i32;
            match state.libsys.fds.get(&fd) {
                None => return Err(EBADF),
                Some(Fd::File(_)) => {
                    held_fd = Some(fd);
                    (PathBuf::new(), false)
                }
                Some(Fd::Dir(path)) => (path.clone(), false),
                Some(Fd::PipeRead(_)) | Some(Fd::PipeWrite(_)) => {
                    return Err(EINVAL)
                }
                Some(Fd::Stdin) | Some(Fd::Stdout) | Some(Fd::Stderr) => {
                    return Err(EINVAL)
                }
                Some(Fd::Socket(_)) | Some(Fd::Kqueue(_)) => {
                    return Err(EINVAL)
                }
            }
        }
        libsys_fn::SETATTRLISTAT => {
            let dirfd = x[0] as i32;
            darwin_kernel::setattrlist::check_lookup_options(options)
                .map_err(|_| ENOTSUP)?;
            if raw_path.starts_with('/') || dirfd == -100 {
                state.libsys.resolve_path_checked(&raw_path, options & FSOPT_NOFOLLOW == 0)?
            } else {
                match state.libsys.fds.get(&dirfd) {
                    None => return Err(EBADF),
                    Some(Fd::Dir(base)) => {
                        // Join lexically, clamped at the
                        // directory: `..` cannot escape it.
                        let mut parts: Vec<&str> =
                            base.to_str().unwrap_or("").split('/').collect();
                        let floor = parts.len();
                        for part in raw_path.split('/') {
                            match part {
                                "" | "." => {}
                                ".." => {
                                    if parts.len() > floor {
                                        parts.pop();
                                    }
                                }
                                p => parts.push(p),
                            }
                        }
                        (PathBuf::from(parts.join("/")), false)
                    }
                    Some(_) => return Err(ENOTDIR),
                }
            }
        }
        _ => {
            darwin_kernel::setattrlist::check_lookup_options(options)
                .map_err(|_| ENOTSUP)?;
            state.libsys.resolve_path_checked(&raw_path, options & FSOPT_NOFOLLOW == 0)?
        }
    };

    // Current attributes from the held target. A
    // trailing slash names a directory.
    let meta = if let Some(fd) = held_fd {
        match state.libsys.fds.get(&fd) {
            Some(Fd::File(file)) => file.metadata().map_err(|e| errno_of(&e))?,
            _ => return Err(EBADF),
        }
    } else {
        let dir_only = raw_path.len() > 1 && raw_path.ends_with('/');
        let meta = if options & FSOPT_NOFOLLOW != 0 && !dir_only {
            std::fs::symlink_metadata(&host)
        } else {
            std::fs::metadata(&host)
        }
        .map_err(|e| errno_of(&e))?;
        if dir_only && !meta.is_dir() {
            return Err(ENOTDIR);
        }
        meta
    };
    let key = (meta.dev(), meta.ino());
    let (def_uid, def_gid) = if under_system { (0, 0) } else { (501, 20) };
    let (uid, gid, flags) = state
        .libsys
        .attr_overrides
        .get(&key)
        .copied()
        .unwrap_or((def_uid, def_gid, 0));
    let current = FileAttrs {
        uid,
        gid,
        mode: meta.mode() & 0o7777,
        flags,
        atime: (meta.atime(), meta.atime_nsec()),
        mtime: (meta.mtime(), meta.mtime_nsec()),
        ctime: (meta.ctime(), meta.ctime_nsec()),
    };

    // Copy in the attrlist and buffer.
    let alist_bytes = core
        .read_bytes(x[alist_at], AttrList::GUEST_SIZE)
        .map_err(|_| EFAULT)?;
    let al = AttrList::from_guest_bytes(&alist_bytes).ok_or(EFAULT)?;
    let buf = if buf_size == 0 || buf_size > 8192 {
        Vec::new()
    } else {
        core.read_bytes(x[buf_at], buf_size)
            .map_err(|_| EFAULT)?
    };

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| (d.as_secs() as i64, d.subsec_nanos() as i64))
        .unwrap_or((0, 0));
    let new = plan_setattr(
        &current,
        &al,
        &buf,
        buf_size,
        options,
        &GuestCred::mobile(),
        now,
    )
    .map_err(|e| match e {
        darwin_kernel::DarwinError::SystemCall { errno, .. } => errno,
        _ => EINVAL,
    })?;
    if new == current {
        return Ok(());
    }

    // Apply: times, then mode, then the override store.
    let to_system_time = |(sec, nsec): (i64, i64)| {
        if sec >= 0 {
            UNIX_EPOCH + std::time::Duration::new(sec as u64, nsec as u32)
        } else {
            UNIX_EPOCH
                - std::time::Duration::new((-sec - 1) as u64, (1_000_000_000 - nsec) as u32)
        }
    };
    if new.atime != current.atime || new.mtime != current.mtime {
        let times = std::fs::FileTimes::new()
            .set_accessed(to_system_time(new.atime))
            .set_modified(to_system_time(new.mtime));
        let result = match held_fd {
            Some(fd) => match state.libsys.fds.get(&fd) {
                Some(Fd::File(file)) => file.set_times(times),
                _ => return Err(EBADF),
            },
            None => std::fs::File::open(&host).and_then(|f| f.set_times(times)),
        };
        result.map_err(|e| errno_of(&e))?;
    }
    if new.mode != current.mode {
        let perms = std::fs::Permissions::from_mode(new.mode);
        let result = match held_fd {
            Some(fd) => match state.libsys.fds.get(&fd) {
                Some(Fd::File(file)) => file.set_permissions(perms),
                _ => return Err(EBADF),
            },
            None => std::fs::set_permissions(&host, perms),
        };
        result.map_err(|e| errno_of(&e))?;
    }
    state
        .libsys
        .attr_overrides
        .insert(key, (new.uid, new.gid, new.flags));
    Ok(())
}

/// Read a setattrlist path with the MAXPATHLEN copy-in
/// bound: no NUL within 1024 bytes is `ENAMETOOLONG`.
fn read_setattr_path(core: &BridgeCore, addr: u64) -> Result<String, i32> {
    let bytes = read_cstr_bytes(core, addr, 1025);
    if bytes.len() >= 1024 {
        return Err(ENAMETOOLONG);
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

// --- socket helpers (network-egress slice) ---

type SockRc = Rc<std::cell::RefCell<crate::guest_sockets::GuestSocket>>;
type KqueueRc = Rc<std::cell::RefCell<darwin_kernel::events::Kqueue>>;

fn sock_of(state: &HleState, fd: i32) -> Result<SockRc, i32> {
    match state.libsys.fds.get(&fd) {
        Some(Fd::Socket(sock)) => Ok(Rc::clone(sock)),
        Some(_) => Err(crate::guest_sockets::ENOTSOCK),
        None => Err(EBADF),
    }
}

fn kqueue_of(state: &HleState, fd: i32) -> Result<KqueueRc, i32> {
    match state.libsys.fds.get(&fd) {
        Some(Fd::Kqueue(kq)) => Ok(Rc::clone(kq)),
        Some(_) => Err(crate::guest_sockets::EINVAL),
        None => Err(EBADF),
    }
}

fn read_sockaddr(
    core: &BridgeCore,
    addr: u64,
    len: u64,
) -> Result<crate::guest_sockets::GuestAddr, i32> {
    if addr == 0 || len < 2 {
        return Err(crate::guest_sockets::EINVAL);
    }
    let bytes = core
        .read_bytes(addr, (len as usize).min(128))
        .map_err(|_| crate::guest_sockets::EFAULT)?;
    crate::guest_sockets::parse_sockaddr(&bytes)
}

fn write_sockaddr(
    core: &mut BridgeCore,
    addr: u64,
    len_ptr: u64,
    guest: &crate::guest_sockets::GuestAddr,
) {
    if addr == 0 || len_ptr == 0 {
        return;
    }
    let bytes = crate::guest_sockets::format_sockaddr(guest);
    let capacity = core.read_bytes(len_ptr, 4).ok().map_or(0, |b| {
        u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize
    });
    let write_len = capacity.min(bytes.len());
    if write_len > 0 {
        let _ = core.write_bytes(addr, &bytes[..write_len]);
    }
    let _ = core.write_bytes(len_ptr, &(bytes.len() as u32).to_le_bytes());
}

/// Host path for a guest AF_UNIX path: resolved into the
/// sandbox like any guest file path, parent created.
fn unix_host_path(state: &mut HleState, guest_path: &str) -> PathBuf {
    let (host, _) = state.libsys.resolve_path(guest_path);
    if let Some(parent) = host.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    host
}

/// Readiness for kqueue/poll/select: (ready, bytes for
/// EVFILT_READ data). Depth caps kqueue-on-kqueue chains.
fn fd_readable(state: &HleState, fd: i32, depth: u32) -> (bool, i64) {
    match state.libsys.fds.get(&fd) {
        Some(Fd::Socket(sock)) => {
            let sock = Rc::clone(sock);
            let mut sock = sock.borrow_mut();
            (sock.readable(), sock.readable_bytes())
        }
        Some(Fd::PipeRead(id)) => match state.libsys.pipes.get(id) {
            Some(buf) => (!buf.is_empty(), buf.len() as i64),
            None => (true, 0),
        },
        Some(Fd::File(_)) => (true, 1),
        Some(Fd::Kqueue(kq)) => {
            if depth > 2 {
                return (false, 0);
            }
            let kq = Rc::clone(kq);
            let now = state.libsys.clock.elapsed_ns() / 1_000_000;
            let readable = |ident: u64| fd_readable(state, ident as i32, depth + 1).0;
            let writable = |ident: u64| fd_writable(state, ident as i32, depth + 1);
            let pending = kq.borrow_mut().pending(now, &readable, &writable);
            (!pending.is_empty(), pending.len() as i64)
        }
        Some(Fd::Stdin) => (false, 0),
        _ => (false, 0),
    }
}

fn fd_writable(state: &HleState, fd: i32, _depth: u32) -> bool {
    match state.libsys.fds.get(&fd) {
        Some(Fd::Socket(sock)) => {
            let sock = Rc::clone(sock);
            let ready = sock.borrow_mut().writable();
            ready
        }
        Some(Fd::PipeWrite(_)) => true,
        Some(Fd::File(_)) | Some(Fd::Stdout) | Some(Fd::Stderr) => true,
        _ => false,
    }
}

fn fd_exception(state: &HleState, fd: i32) -> bool {
    match state.libsys.fds.get(&fd) {
        Some(Fd::Socket(sock)) => {
            let sock = Rc::clone(sock);
            let err = sock.borrow_mut().pending_error();
            err != 0
        }
        _ => false,
    }
}

/// The libSystem C-function handler. Indices 396+ (see
/// libsys_fn) and MATH_BASE+kind for math symbols.
pub fn call_libsys_fn(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    index: u32,
    gate: &mut DirectGate,
) -> Result<(), BridgeError> {
    use libsys_fn as f;
    let x = gate.x;
    if (f::MATH_BASE..f::MATH_BASE + 160).contains(&index) {
        return eval_math(core, index - f::MATH_BASE, gate);
    }
    match index {
        // --- heap ---
        f::MALLOC => {
            let mut state = cell.borrow_mut();
            let addr = state.libsys.heap_alloc(core, x[0], 16);
            if addr == 0 {
                fail(core, &mut state, gate, ENOMEM);
            } else {
                ret(gate, addr);
            }
        }
        f::CALLOC => {
            let mut state = cell.borrow_mut();
            let total = x[0].saturating_mul(x[1]);
            let addr = state.libsys.heap_alloc(core, total, 16);
            if addr == 0 {
                fail(core, &mut state, gate, ENOMEM);
            } else {
                let zeros = vec![0u8; total.min(1 << 24) as usize];
                if total > 0 {
                    put_bytes(core, addr, &zeros);
                }
                ret(gate, addr);
            }
        }
        f::REALLOC => {
            let mut state = cell.borrow_mut();
            let (ptr, size) = (x[0], x[1]);
            if ptr == 0 {
                let addr = state.libsys.heap_alloc(core, size, 16);
                ret(gate, addr);
                return Ok(());
            }
            if size == 0 {
                state.libsys.heap_free_block(ptr);
                ret(gate, 0);
                return Ok(());
            }
            let old_size = state.libsys.heap_size_of(ptr);
            if size <= old_size {
                // Shrink in place; free a large tail. The
                // block total spans from the block base
                // (which may precede ptr by an alignment
                // front), so the freed tail starts at
                // base + front + size,
                // not ptr + size with a total-relative tail.
                if let Some(entry) = state.libsys.heap_used.get_mut(&ptr) {
                    let front = ptr - entry.1;
                    let needed = front + size;
                    let tail = entry.2.saturating_sub(needed);
                    entry.0 = size;
                    if tail >= 32 {
                        let free_addr = entry.1 + needed;
                        entry.2 = needed;
                        state.libsys.heap_free.push((free_addr, tail));
                    }
                }
                ret(gate, ptr);
                return Ok(());
            }
            let addr = state.libsys.heap_alloc(core, size, 16);
            if addr == 0 {
                fail(core, &mut state, gate, ENOMEM);
                return Ok(());
            }
            let copy_len = old_size.min(size) as usize;
            let bytes = guest_bytes(core, ptr, copy_len);
            put_bytes(core, addr, &bytes);
            state.libsys.heap_free_block(ptr);
            ret(gate, addr);
        }
        f::FREE => {
            let mut state = cell.borrow_mut();
            if x[0] != 0 {
                state.libsys.heap_free_block(x[0]);
            }
            ret(gate, 0);
        }
        f::POSIX_MEMALIGN => {
            let mut state = cell.borrow_mut();
            let align = x[1];
            if align < 8 || !align.is_power_of_two() {
                ret(gate, EINVAL as u64);
                return Ok(());
            }
            let addr = state.libsys.heap_alloc(core, x[2], align);
            if addr == 0 {
                ret(gate, ENOMEM as u64);
            } else {
                core.write_u64(x[0], addr);
                ret(gate, 0);
            }
        }
        f::ALIGNED_ALLOC => {
            let mut state = cell.borrow_mut();
            let addr = state.libsys.heap_alloc(core, x[1], x[0].max(16));
            ret(gate, addr);
        }
        f::MALLOC_SIZE => {
            let state = cell.borrow();
            ret(gate, state.libsys.heap_size_of(x[0]));
        }
        f::MALLOC_GOOD_SIZE => {
            ret(gate, x[0].max(16).div_ceil(16) * 16);
        }
        f::VALLOC => {
            let mut state = cell.borrow_mut();
            let addr = state.libsys.heap_alloc(core, x[0], 16384);
            ret(gate, addr);
        }
        f::MALLOC_DEFAULT_ZONE => {
            ret(gate, core.data_slot(&[0x5au8; 8]));
        }
        f::MALLOC_ZONE_MALLOC => {
            let mut state = cell.borrow_mut();
            ret(gate, state.libsys.heap_alloc(core, x[1], 16));
        }
        f::MALLOC_ZONE_CALLOC => {
            let mut state = cell.borrow_mut();
            let total = x[1].saturating_mul(x[2]);
            let addr = state.libsys.heap_alloc(core, total, 16);
            if addr != 0 && total > 0 {
                let zeros = vec![0u8; total.min(1 << 24) as usize];
                put_bytes(core, addr, &zeros);
            }
            ret(gate, addr);
        }
        f::MALLOC_ZONE_REALLOC => {
            gate.x[0] = x[1];
            gate.x[1] = x[2];
            return call_libsys_fn(cell, core, f::REALLOC, gate);
        }
        f::MALLOC_ZONE_FREE => {
            let mut state = cell.borrow_mut();
            if x[1] != 0 {
                state.libsys.heap_free_block(x[1]);
            }
            ret(gate, 0);
        }
        f::ERROR_FN => {
            let mut state = cell.borrow_mut();
            ret(gate, state.libsys.errno_addr(core));
        }
        // --- file IO ---
        f::WRITE => {
            let bytes = guest_bytes(core, x[1], x[2] as usize);
            let mut state = cell.borrow_mut();
            // Standard fds exist from process start: a raw
            // write(1) before any stdio call must land.
            state.libsys.ensure_files(core);
            let HleState { libsys, log_lines, .. } = &mut *state;
            match libsys.fd_write_errno(log_lines, x[0] as i32, &bytes) {
                Ok(n) => ret_i64(gate, n as i64),
                Err(e) => {
                    state.libsys.set_errno(core, e);
                    ret_i64(gate, -1);
                }
            }
        }
        f::READ => {
            let mut buf = vec![0u8; x[2] as usize];
            let mut state = cell.borrow_mut();
            state.libsys.ensure_files(core);
            match state.libsys.fd_read_errno(x[0] as i32, &mut buf) {
                Ok(n) => {
                    if n > 0 {
                        put_bytes(core, x[1], &buf[..n]);
                    }
                    ret_i64(gate, n as i64);
                }
                Err(e) => {
                    state.libsys.set_errno(core, e);
                    ret_i64(gate, -1);
                }
            }
        }
        f::OPEN => {
            let path = read_cstr_lossy(core, x[0]);
            let mut state = cell.borrow_mut();
            match open_guest_path(&mut state, &path, x[1] as u32) {
                Ok(fd) => {
                    let flags = x[1] as i32;
                    state.libsys.fd_flags.insert(
                        fd,
                        FdFlags {
                            cloexec: flags & O_CLOEXEC != 0,
                            clofork: flags & O_CLOFORK != 0,
                            nonblock: flags & O_NONBLOCK != 0,
                        },
                    );
                    ret_i64(gate, fd as i64);
                }
                Err(e) => fail(core, &mut state, gate, e),
            }
        }
        f::CLOSE => {
            let mut state = cell.borrow_mut();
            let fd = x[0] as i32;
            state.libsys.release_fd(fd);
            if state.libsys.fds.remove(&fd).is_some() {
                if fd <= 2 {
                    state.libsys.closed_fds.insert(fd);
                }
                ret(gate, 0);
            } else {
                fail(core, &mut state, gate, EBADF);
            }
        }
        f::LSEEK => {
            let mut state = cell.borrow_mut();
            let fd = x[0] as i32;
            let offset = x[1] as i64;
            let whence = x[2] as i32;
            match state.libsys.fds.get_mut(&fd) {
                Some(Fd::File(file)) => {
                    let pos = match whence {
                        0 => SeekFrom::Start(offset.max(0) as u64),
                        1 => SeekFrom::Current(offset),
                        _ => SeekFrom::End(offset),
                    };
                    match file.seek(pos) {
                        Ok(p) => ret_i64(gate, p as i64),
                        Err(e) => fail(core, &mut state, gate, errno_of(&e)),
                    }
                }
                Some(Fd::Dir(_)) => ret_i64(gate, 0),
                _ => fail(core, &mut state, gate, EBADF),
            }
        }
        f::FSTAT => {
            let state = cell.borrow();
            match fd_meta(&state, x[0] as i32) {
                Some(meta) => {
                    fill_stat(core, x[1], &meta);
                    ret(gate, 0);
                }
                None => {
                    // Sockets and kqueues stat as S_IFSOCK /
                    // S_IFIFO with zero size, like Darwin.
                    let mode = match state.libsys.fds.get(&(x[0] as i32)) {
                        Some(Fd::Socket(_)) => Some(0o140777u16),
                        Some(Fd::Kqueue(_)) => Some(0o010777u16),
                        _ => None,
                    };
                    match mode {
                        Some(mode) => {
                            let mut b = [0u8; 144];
                            b[4..6].copy_from_slice(&mode.to_le_bytes());
                            b[6..8].copy_from_slice(&1u16.to_le_bytes());
                            b[112..116].copy_from_slice(&4096i32.to_le_bytes());
                            put_bytes(core, x[1], &b);
                            ret(gate, 0);
                        }
                        None => {
                            drop(state);
                            let mut state = cell.borrow_mut();
                            fail(core, &mut state, gate, EBADF);
                        }
                    }
                }
            }
        }
        f::STAT | f::LSTAT => {
            let path = read_cstr_lossy(core, x[0]);
            let mut state = cell.borrow_mut();
            let (host, _) = match state.libsys.resolve_path_checked(&path, index == f::STAT) {
                Ok(v) => v,
                Err(e) => {
                    fail(core, &mut state, gate, e);
                    return Ok(());
                }
            };
            let meta = if index == f::LSTAT {
                std::fs::symlink_metadata(&host)
            } else {
                std::fs::metadata(&host)
            };
            match meta {
                Ok(m) => {
                    fill_stat(core, x[1], &m);
                    ret(gate, 0);
                }
                Err(e) => fail(core, &mut state, gate, errno_of(&e)),
            }
        }
        f::ACCESS => {
            let path = read_cstr_lossy(core, x[0]);
            let mut state = cell.borrow_mut();
            let (host, under_system) = match state.libsys.resolve_path_checked(&path, true) {
                Ok(v) => v,
                Err(e) => {
                    fail(core, &mut state, gate, e);
                    return Ok(());
                }
            };
            if let Err(e) = std::fs::metadata(&host) {
                fail(core, &mut state, gate, errno_of(&e));
            } else if under_system && x[1] & 2 != 0 {
                fail(core, &mut state, gate, EROFS);
            } else {
                ret(gate, 0);
            }
        }
        f::FTRUNCATE => {
            let mut state = cell.borrow_mut();
            let fd = x[0] as i32;
            match state.libsys.fds.get(&fd) {
                Some(Fd::File(file)) => match file.set_len(x[1]) {
                    Ok(()) => ret(gate, 0),
                    Err(e) => fail(core, &mut state, gate, errno_of(&e)),
                },
                _ => fail(core, &mut state, gate, EBADF),
            }
        }
        f::TRUNCATE => {
            let path = read_cstr_lossy(core, x[0]);
            let mut state = cell.borrow_mut();
            let (host, under_system) = match state.libsys.resolve_path_checked(&path, true) {
                Ok(v) => v,
                Err(e) => {
                    fail(core, &mut state, gate, e);
                    return Ok(());
                }
            };
            if under_system {
                fail(core, &mut state, gate, EROFS);
                return Ok(());
            }
            match std::fs::OpenOptions::new().write(true).open(&host) {
                Ok(file) => match file.set_len(x[1]) {
                    Ok(()) => ret(gate, 0),
                    Err(e) => fail(core, &mut state, gate, errno_of(&e)),
                },
                Err(e) => fail(core, &mut state, gate, errno_of(&e)),
            }
        }
        f::UNLINK => {
            let path = read_cstr_lossy(core, x[0]);
            let mut state = cell.borrow_mut();
            let (host, under_system) = match state.libsys.resolve_path_checked(&path, false) {
                Ok(v) => v,
                Err(e) => {
                    fail(core, &mut state, gate, e);
                    return Ok(());
                }
            };
            if under_system {
                fail(core, &mut state, gate, EROFS);
                return Ok(());
            }
            match std::fs::remove_file(&host) {
                Ok(()) => ret(gate, 0),
                Err(e) => fail(core, &mut state, gate, errno_of(&e)),
            }
        }
        f::RENAME => {
            let from = read_cstr_lossy(core, x[0]);
            let to = read_cstr_lossy(core, x[1]);
            let mut state = cell.borrow_mut();
            let (host_from, sys_from) = match state.libsys.resolve_path_checked(&from, false) {
                Ok(v) => v,
                Err(e) => {
                    fail(core, &mut state, gate, e);
                    return Ok(());
                }
            };
            let (host_to, sys_to) = match state.libsys.resolve_path_checked(&to, false) {
                Ok(v) => v,
                Err(e) => {
                    fail(core, &mut state, gate, e);
                    return Ok(());
                }
            };
            if sys_from || sys_to {
                fail(core, &mut state, gate, EROFS);
                return Ok(());
            }
            match std::fs::rename(&host_from, &host_to) {
                Ok(()) => ret(gate, 0),
                Err(e) => fail(core, &mut state, gate, errno_of(&e)),
            }
        }
        f::MKDIR => {
            let path = read_cstr_lossy(core, x[0]);
            let mut state = cell.borrow_mut();
            let (host, under_system) = match state.libsys.resolve_path_checked(&path, false) {
                Ok(v) => v,
                Err(e) => {
                    fail(core, &mut state, gate, e);
                    return Ok(());
                }
            };
            if under_system {
                fail(core, &mut state, gate, EROFS);
                return Ok(());
            }
            match std::fs::create_dir(&host) {
                Ok(()) => ret(gate, 0),
                Err(e) => fail(core, &mut state, gate, errno_of(&e)),
            }
        }
        f::RMDIR => {
            let path = read_cstr_lossy(core, x[0]);
            let mut state = cell.borrow_mut();
            let (host, under_system) = match state.libsys.resolve_path_checked(&path, false) {
                Ok(v) => v,
                Err(e) => {
                    fail(core, &mut state, gate, e);
                    return Ok(());
                }
            };
            if under_system {
                fail(core, &mut state, gate, EROFS);
                return Ok(());
            }
            match std::fs::remove_dir(&host) {
                Ok(()) => ret(gate, 0),
                Err(e) => fail(core, &mut state, gate, errno_of(&e)),
            }
        }
        f::GETCWD => {
            let mut state = cell.borrow_mut();
            let cwd = state.libsys.sandbox().to_string_lossy().to_string();
            if x[0] == 0 {
                let addr = state.libsys.heap_alloc(core, cwd.len() as u64 + 1, 16);
                write_cstr(core, addr, &cwd, cwd.len() + 1);
                ret(gate, addr);
            } else {
                write_cstr(core, x[0], &cwd, x[1] as usize);
                ret(gate, x[0]);
            }
        }
        f::CHDIR => {
            let path = read_cstr_lossy(core, x[0]);
            let mut state = cell.borrow_mut();
            let (host, _) = match state.libsys.resolve_path_checked(&path, true) {
                Ok(v) => v,
                Err(e) => {
                    fail(core, &mut state, gate, e);
                    return Ok(());
                }
            };
            match std::fs::metadata(&host) {
                Ok(m) if m.is_dir() => ret(gate, 0),
                Ok(_) => fail(core, &mut state, gate, ENOTDIR),
                Err(e) => fail(core, &mut state, gate, errno_of(&e)),
            }
        }
        f::REALPATH => {
            let path = read_cstr_lossy(core, x[0]);
            let mut state = cell.borrow_mut();
            let (host, under_system) = match state.libsys.resolve_path_checked(&path, true) {
                Ok(v) => v,
                Err(e) => {
                    fail(core, &mut state, gate, e);
                    return Ok(());
                }
            };
            if let Err(e) = std::fs::metadata(&host) {
                fail(core, &mut state, gate, errno_of(&e));
                return Ok(());
            }
            let guest = state.libsys.guest_path_for(&host, under_system);
            if x[1] == 0 {
                let addr = state.libsys.heap_alloc(core, guest.len() as u64 + 1, 16);
                write_cstr(core, addr, &guest, guest.len() + 1);
                ret(gate, addr);
            } else {
                write_cstr(core, x[1], &guest, 1024);
                ret(gate, x[1]);
            }
        }
        f::PREAD => {
            let mut buf = vec![0u8; x[2] as usize];
            let mut state = cell.borrow_mut();
            let fd = x[0] as i32;
            let result = match state.libsys.fds.get(&fd) {
                Some(Fd::File(file)) => {
                    use std::os::unix::fs::FileExt;
                    file.read_at(&mut buf, x[3])
                }
                _ => Err(std::io::Error::from_raw_os_error(9)),
            };
            match result {
                Ok(n) => {
                    put_bytes(core, x[1], &buf[..n]);
                    ret_i64(gate, n as i64);
                }
                Err(e) => fail(core, &mut state, gate, errno_of(&e)),
            }
        }
        f::PWRITE => {
            let bytes = guest_bytes(core, x[1], x[2] as usize);
            let mut state = cell.borrow_mut();
            let fd = x[0] as i32;
            let result = match state.libsys.fds.get(&fd) {
                Some(Fd::File(file)) => {
                    use std::os::unix::fs::FileExt;
                    file.write_at(&bytes, x[3])
                }
                _ => Err(std::io::Error::from_raw_os_error(9)),
            };
            match result {
                Ok(n) => ret_i64(gate, n as i64),
                Err(e) => fail(core, &mut state, gate, errno_of(&e)),
            }
        }
        f::FCNTL => {
            let mut state = cell.borrow_mut();
            let fd = x[0] as i32;
            let cmd = x[1] as i32;
            // fcntl is variadic: on Darwin arm64 the third
            // argument rides the stack, not x2.
            let arg = core.read_u64(gate.sp).unwrap_or(0) as i32;
            if !state.libsys.fds.contains_key(&fd) {
                fail(core, &mut state, gate, EBADF);
                return Ok(());
            }
            match cmd {
                0 => {
                    // F_DUPFD: duplicate to a fresh fd. The
                    // minimum in arg is honored by allocation
                    // order only loosely: descriptors are
                    // handed out past the counter, never below
                    // it, so a minimum under the counter is
                    // met and a larger one is not searched for.
                    match state.libsys.clone_fd_kind(fd) {
                        Some(new_fd_kind) => {
                            let mut flags = state
                                .libsys
                                .fd_flags
                                .get(&fd)
                                .copied()
                                .unwrap_or_default();
                            flags.cloexec = false;
                            flags.clofork = false;
                            let new_fd = state.libsys.alloc_fd(new_fd_kind);
                            state.libsys.fd_flags.insert(new_fd, flags);
                            ret_i64(gate, new_fd as i64);
                        }
                        None => fail(core, &mut state, gate, EIO),
                    }
                }
                // F_GETFD: the descriptor flags pipe2/dup3 set.
                1 => {
                    let flags = state
                        .libsys
                        .fd_flags
                        .get(&fd)
                        .copied()
                        .unwrap_or_default();
                    ret_i64(
                        gate,
                        (if flags.cloexec { FD_CLOEXEC } else { 0 }
                            | if flags.clofork { FD_CLOFORK } else { 0 })
                            as i64,
                    );
                }
                // F_SETFD.
                2 => {
                    let flags = state.libsys.fd_flags.entry(fd).or_default();
                    flags.cloexec = arg & FD_CLOEXEC != 0;
                    flags.clofork = arg & FD_CLOFORK != 0;
                    ret(gate, 0);
                }
                // F_GETFL: this layer tracks O_NONBLOCK as
                // the one status bit; access mode and append
                // live in the host file, not the table.
                3 => {
                    let mut nonblock = state
                        .libsys
                        .fd_flags
                        .get(&fd)
                        .map(|f| f.nonblock)
                        .unwrap_or(false);
                    if let Some(Fd::Socket(sock)) = state.libsys.fds.get(&fd) {
                        nonblock = sock.borrow().nonblock();
                    }
                    ret_i64(gate, if nonblock { O_NONBLOCK as i64 } else { 0 });
                }
                // F_SETFL.
                4 => {
                    let flags = state.libsys.fd_flags.entry(fd).or_default();
                    flags.nonblock = arg & O_NONBLOCK != 0;
                    if let Some(Fd::Socket(sock)) = state.libsys.fds.get(&fd) {
                        let sock = Rc::clone(sock);
                        sock.borrow_mut().set_nonblock(arg & O_NONBLOCK != 0);
                    }
                    ret(gate, 0);
                }
                _ => ret(gate, 0),
            }
        }
        f::IOCTL => {
            let mut state = cell.borrow_mut();
            let request = x[1] as u32;
            match request {
                0x40087468 => {
                    // TIOCGWINSZ: rows, cols, xpix, ypix.
                    let mut b = [0u8; 8];
                    b[0..2].copy_from_slice(&24u16.to_le_bytes());
                    b[2..4].copy_from_slice(&80u16.to_le_bytes());
                    put_bytes(core, x[2], &b);
                    ret(gate, 0);
                }
                0x4004667f => {
                    put_bytes(core, x[2], &0i32.to_le_bytes());
                    ret(gate, 0);
                }
                _ => fail(core, &mut state, gate, ENOTTY),
            }
        }
        f::DUP => {
            let mut state = cell.borrow_mut();
            let fd = x[0] as i32;
            match state.libsys.clone_fd_kind(fd) {
                Some(kind) => {
                    let mut flags = state
                        .libsys
                        .fd_flags
                        .get(&fd)
                        .copied()
                        .unwrap_or_default();
                    flags.cloexec = false;
                    flags.clofork = false;
                    let new_fd = state.libsys.alloc_fd(kind);
                    state.libsys.fd_flags.insert(new_fd, flags);
                    ret_i64(gate, new_fd as i64);
                }
                None => fail(core, &mut state, gate, EBADF),
            }
        }
        f::DUP2 => {
            let mut state = cell.borrow_mut();
            let (from, to) = (x[0] as i32, x[1] as i32);
            if from == to {
                if state.libsys.fds.contains_key(&from) {
                    ret_i64(gate, to as i64);
                } else {
                    fail(core, &mut state, gate, EBADF);
                }
                return Ok(());
            }
            match state.libsys.clone_fd_kind(from) {
                Some(kind) => {
                    let mut flags = state
                        .libsys
                        .fd_flags
                        .get(&from)
                        .copied()
                        .unwrap_or_default();
                    flags.cloexec = false;
                    flags.clofork = false;
                    state.libsys.install_fd(to, kind, flags);
                    ret_i64(gate, to as i64);
                }
                None => fail(core, &mut state, gate, EBADF),
            }
        }
        f::DUP3 => {
            let mut state = cell.borrow_mut();
            let (from, to, flags) = (x[0] as i32, x[1] as i32, x[2] as i32);
            if flags & !(O_CLOEXEC | O_CLOFORK) != 0 || from == to {
                fail(core, &mut state, gate, EINVAL);
                return Ok(());
            }
            if !(0..1024).contains(&to) {
                fail(core, &mut state, gate, EBADF);
                return Ok(());
            }
            match state.libsys.clone_fd_kind(from) {
                Some(kind) => {
                    let mut new_flags = state
                        .libsys
                        .fd_flags
                        .get(&from)
                        .copied()
                        .unwrap_or_default();
                    new_flags.cloexec = flags & O_CLOEXEC != 0;
                    new_flags.clofork = flags & O_CLOFORK != 0;
                    state.libsys.install_fd(to, kind, new_flags);
                    ret_i64(gate, to as i64);
                }
                None => fail(core, &mut state, gate, EBADF),
            }
        }
        f::PIPE => {
            let mut state = cell.borrow_mut();
            let id = state.libsys.next_pipe;
            state.libsys.next_pipe += 1;
            state.libsys.pipes.insert(
                id,
                PipeBuf {
                    buf: VecDeque::new(),
                    readers: 1,
                    writers: 1,
                },
            );
            let read_fd = state.libsys.alloc_fd(Fd::PipeRead(id));
            let write_fd = state.libsys.alloc_fd(Fd::PipeWrite(id));
            core.write_u64(x[0], ((write_fd as u64) << 32) | (read_fd as u64 & 0xffff_ffff));
            ret(gate, 0);
        }
        f::PIPE2 => {
            let mut state = cell.borrow_mut();
            let flags = x[1] as i32;
            if flags & !(O_NONBLOCK | O_CLOEXEC | O_CLOFORK) != 0 {
                fail(core, &mut state, gate, EINVAL);
                return Ok(());
            }
            let id = state.libsys.next_pipe;
            state.libsys.next_pipe += 1;
            state.libsys.pipes.insert(
                id,
                PipeBuf {
                    buf: VecDeque::new(),
                    readers: 1,
                    writers: 1,
                },
            );
            let pair_flags = FdFlags {
                cloexec: flags & O_CLOEXEC != 0,
                clofork: flags & O_CLOFORK != 0,
                nonblock: flags & O_NONBLOCK != 0,
            };
            let read_fd = state.libsys.alloc_fd(Fd::PipeRead(id));
            state.libsys.fd_flags.insert(read_fd, pair_flags);
            let write_fd = state.libsys.alloc_fd(Fd::PipeWrite(id));
            state.libsys.fd_flags.insert(write_fd, pair_flags);
            core.write_u64(x[0], ((write_fd as u64) << 32) | (read_fd as u64 & 0xffff_ffff));
            ret(gate, 0);
        }
        f::ISATTY => {
            ret(gate, 0);
        }
        f::FSYNC => {
            let mut state = cell.borrow_mut();
            let fd = x[0] as i32;
            match state.libsys.fds.get(&fd) {
                Some(Fd::File(file)) => match file.sync_all() {
                    Ok(()) => ret(gate, 0),
                    Err(e) => fail(core, &mut state, gate, errno_of(&e)),
                },
                Some(_) => ret(gate, 0),
                None => fail(core, &mut state, gate, EBADF),
            }
        }
        f::OPENDIR => {
            let path = read_cstr_lossy(core, x[0]);
            let mut state = cell.borrow_mut();
            let (host, _) = match state.libsys.resolve_path_checked(&path, true) {
                Ok(v) => v,
                Err(e) => {
                    fail(core, &mut state, gate, e);
                    return Ok(());
                }
            };
            match std::fs::read_dir(&host) {
                Ok(read) => {
                    let mut entries: Vec<(String, u8)> =
                        vec![(".".to_string(), 4), ("..".to_string(), 4)];
                    for entry in read.flatten() {
                        let name = entry.file_name().to_string_lossy().to_string();
                        let dtype = match entry.file_type() {
                            Ok(t) if t.is_dir() => 4,
                            Ok(t) if t.is_symlink() => 10,
                            Ok(t) if t.is_file() => 8,
                            _ => 0,
                        };
                        entries.push((name, dtype));
                    }
                    let dirent_addr = core.data_alloc(1048, 8);
                    let handle = core.data_alloc(64, 8);
                    state.libsys.dir_handles.insert(
                        handle,
                        DirState { entries, index: 0, dirent_addr },
                    );
                    ret(gate, handle);
                }
                Err(e) => fail(core, &mut state, gate, errno_of(&e)),
            }
        }
        f::READDIR => {
            let mut state = cell.borrow_mut();
            match state.libsys.dir_handles.get_mut(&x[0]) {
                Some(dir) => {
                    if dir.index >= dir.entries.len() {
                        ret(gate, 0);
                        return Ok(());
                    }
                    let (name, dtype) = dir.entries[dir.index].clone();
                    let seekoff = dir.index as u64;
                    dir.index += 1;
                    let addr = dir.dirent_addr;
                    let mut b = vec![0u8; 1048];
                    let ino = name
                        .bytes()
                        .fold(0xcbf29ce484222325u64, |h, c| {
                            (h ^ c as u64).wrapping_mul(0x100000001b3)
                        });
                    b[0..8].copy_from_slice(&ino.to_le_bytes());
                    b[8..16].copy_from_slice(&seekoff.to_le_bytes());
                    b[16..18].copy_from_slice(&1048u16.to_le_bytes());
                    b[18..20].copy_from_slice(&(name.len() as u16).to_le_bytes());
                    b[20] = dtype;
                    let name_bytes = name.as_bytes();
                    let n = name_bytes.len().min(1023);
                    b[21..21 + n].copy_from_slice(&name_bytes[..n]);
                    put_bytes(core, addr, &b);
                    ret(gate, addr);
                }
                None => fail(core, &mut state, gate, EBADF),
            }
        }
        f::CLOSEDIR => {
            let mut state = cell.borrow_mut();
            if state.libsys.dir_handles.remove(&x[0]).is_some() {
                ret(gate, 0);
            } else {
                fail(core, &mut state, gate, EBADF);
            }
        }
        f::READLINK => {
            let path = read_cstr_lossy(core, x[0]);
            let mut state = cell.borrow_mut();
            let (host, _) = match state.libsys.resolve_path_checked(&path, false) {
                Ok(v) => v,
                Err(e) => {
                    fail(core, &mut state, gate, e);
                    return Ok(());
                }
            };
            match std::fs::read_link(&host) {
                Ok(target) => {
                    let text = target.to_string_lossy().to_string();
                    let n = text.len().min(x[2] as usize);
                    put_bytes(core, x[1], &text.as_bytes()[..n]);
                    ret_i64(gate, n as i64);
                }
                Err(e) => fail(core, &mut state, gate, errno_of(&e)),
            }
        }
        f::SYMLINK => {
            let target = read_cstr_lossy(core, x[0]);
            let path = read_cstr_lossy(core, x[1]);
            let mut state = cell.borrow_mut();
            let (host, under_system) = match state.libsys.resolve_path_checked(&path, false) {
                Ok(v) => v,
                Err(e) => {
                    fail(core, &mut state, gate, e);
                    return Ok(());
                }
            };
            if under_system {
                fail(core, &mut state, gate, EROFS);
                return Ok(());
            }
            match std::os::unix::fs::symlink(&target, &host) {
                Ok(()) => ret(gate, 0),
                Err(e) => fail(core, &mut state, gate, errno_of(&e)),
            }
        }
        f::LINK => {
            let from = read_cstr_lossy(core, x[0]);
            let to = read_cstr_lossy(core, x[1]);
            let mut state = cell.borrow_mut();
            let (host_from, _) = match state.libsys.resolve_path_checked(&from, false) {
                Ok(v) => v,
                Err(e) => {
                    fail(core, &mut state, gate, e);
                    return Ok(());
                }
            };
            let (host_to, under_system) = match state.libsys.resolve_path_checked(&to, false) {
                Ok(v) => v,
                Err(e) => {
                    fail(core, &mut state, gate, e);
                    return Ok(());
                }
            };
            if under_system {
                fail(core, &mut state, gate, EROFS);
                return Ok(());
            }
            match std::fs::hard_link(&host_from, &host_to) {
                Ok(()) => ret(gate, 0),
                Err(e) => fail(core, &mut state, gate, errno_of(&e)),
            }
        }
        f::CHMOD => {
            let path = read_cstr_lossy(core, x[0]);
            let mut state = cell.borrow_mut();
            let (host, under_system) = match state.libsys.resolve_path_checked(&path, true) {
                Ok(v) => v,
                Err(e) => {
                    fail(core, &mut state, gate, e);
                    return Ok(());
                }
            };
            if under_system {
                fail(core, &mut state, gate, EROFS);
                return Ok(());
            }
            use std::os::unix::fs::PermissionsExt;
            match std::fs::set_permissions(
                &host,
                std::fs::Permissions::from_mode(x[1] as u32 & 0o7777),
            ) {
                Ok(()) => ret(gate, 0),
                Err(e) => fail(core, &mut state, gate, errno_of(&e)),
            }
        }
        f::FCHMOD => {
            let mut state = cell.borrow_mut();
            let fd = x[0] as i32;
            match state.libsys.fds.get(&fd) {
                Some(Fd::File(file)) => {
                    use std::os::unix::fs::PermissionsExt;
                    match file.set_permissions(std::fs::Permissions::from_mode(
                        x[1] as u32 & 0o7777,
                    )) {
                        Ok(()) => ret(gate, 0),
                        Err(e) => fail(core, &mut state, gate, errno_of(&e)),
                    }
                }
                Some(_) => ret(gate, 0),
                None => fail(core, &mut state, gate, EBADF),
            }
        }
        f::FLOCK => {
            ret(gate, 0);
        }
        f::MMAP => {
            let mut state = cell.borrow_mut();
            let len = x[1];
            if len == 0 {
                state.libsys.set_errno(core, EINVAL);
                ret(gate, u64::MAX);
                return Ok(());
            }
            let addr = state.libsys.heap_alloc(core, len, 16384);
            if addr == 0 {
                state.libsys.set_errno(core, ENOMEM);
                ret(gate, u64::MAX);
                return Ok(());
            }
            let fd = x[4] as i32;
            if fd >= 0 {
                if let Some(Fd::File(file)) = state.libsys.fds.get(&fd) {
                    use std::os::unix::fs::FileExt;
                    let mut buf = vec![0u8; len as usize];
                    if let Ok(n) = file.read_at(&mut buf, x[5]) {
                        put_bytes(core, addr, &buf[..n]);
                    }
                }
            }
            ret(gate, addr);
        }
        f::MUNMAP => {
            let mut state = cell.borrow_mut();
            state.libsys.heap_free_block(x[0]);
            ret(gate, 0);
        }
        f::MPROTECT | f::MSYNC => {
            ret(gate, 0);
        }
        // --- environment / process ---
        f::GETENV => {
            let name = read_cstr_lossy(core, x[0]);
            let mut state = cell.borrow_mut();
            ret(gate, state.libsys.env_value_addr(core, &name));
        }
        f::SETENV => {
            let name = read_cstr_lossy(core, x[0]);
            let value = read_cstr_lossy(core, x[1]);
            let mut state = cell.borrow_mut();
            if x[2] == 0 && state.libsys.env.contains_key(&name) {
                ret(gate, 0);
                return Ok(());
            }
            state.libsys.env.insert(name, value);
            state.libsys.environ_slot = 0;
            state.libsys.envp_addr = 0;
            ret(gate, 0);
        }
        f::UNSETENV => {
            let name = read_cstr_lossy(core, x[0]);
            let mut state = cell.borrow_mut();
            state.libsys.env.remove(&name);
            state.libsys.environ_slot = 0;
            state.libsys.envp_addr = 0;
            ret(gate, 0);
        }
        f::NS_GET_ENVIRON => {
            let mut state = cell.borrow_mut();
            ret(gate, state.libsys.ensure_environ(core));
        }
        f::GETPROGNAME => {
            let mut state = cell.borrow_mut();
            if state.libsys.progname_addr == 0 {
                let name = if state.libsys.progname.is_empty() {
                    "GuestApp".to_string()
                } else {
                    state.libsys.progname.clone()
                };
                let addr = core.data_alloc(name.len() + 1, 1);
                write_cstr(core, addr, &name, name.len() + 1);
                state.libsys.progname_addr = addr;
            }
            ret(gate, state.libsys.progname_addr);
        }
        f::SETPROGNAME => {
            let name = read_cstr_lossy(core, x[0]);
            let mut state = cell.borrow_mut();
            state.libsys.progname = name;
            state.libsys.progname_addr = 0;
            ret(gate, 0);
        }
        f::ABORT => {
            return Err(BridgeError::Dispatch("guest abort".into()));
        }
        f::EXIT => {
            let mut state = cell.borrow_mut();
            exit_guest(&mut state, core, gate, x[0] & 0xff, false);
        }
        f::_EXIT => {
            let mut state = cell.borrow_mut();
            exit_guest(&mut state, core, gate, x[0] & 0xff, true);
        }
        f::ATEXIT => {
            let mut state = cell.borrow_mut();
            state.libsys.atexit_handlers.push((x[0], 0));
            ret(gate, 0);
        }
        f::CXA_ATEXIT => {
            let mut state = cell.borrow_mut();
            state.libsys.atexit_handlers.push((x[0], x[1]));
            ret(gate, 0);
        }
        f::CXA_FINALIZE => {
            ret(gate, 0);
        }
        f::CXA_GUARD_ACQUIRE => {
            let guard = core.read_bytes(x[0], 1).unwrap_or_default();
            if guard.first().copied().unwrap_or(0) != 0 {
                ret(gate, 0);
            } else {
                put_bytes(core, x[0], &[1u8]);
                ret(gate, 1);
            }
        }
        f::CXA_GUARD_RELEASE => {
            put_bytes(core, x[0], &[1u8]);
            ret(gate, 0);
        }
        f::CXA_GUARD_ABORT => {
            put_bytes(core, x[0], &[0u8]);
            ret(gate, 0);
        }
        f::CXA_THROW => {
            return Err(BridgeError::Dispatch(
                "__cxa_throw: C++ exceptions across the bridge are not supported".into(),
            ));
        }
        // --- time ---
        f::CLOCK_GETTIME => {
            let clk = x[0] as i32;
            let (sec, nsec) = if clk == 0 {
                now_realtime()
            } else {
                // Monotonic family (CLOCK_MONOTONIC and the
                // raw/uptime variants): same elapsed source
                // as the mach counter. No sleep model, so
                // sleep-inclusive and sleep-exclusive ids
                // coincide.
                let state = cell.borrow();
                state.libsys.clock.monotonic_timespec()
            };
            let mut b = [0u8; 16];
            b[0..8].copy_from_slice(&sec.to_le_bytes());
            b[8..16].copy_from_slice(&nsec.to_le_bytes());
            put_bytes(core, x[1], &b);
            ret(gate, 0);
        }
        f::CLOCK_GETRES => {
            // Monotonic resolution is one 24 MHz tick
            // (125/3 ns, reported rounded up); realtime
            // keeps the host nanosecond resolution.
            let res_ns: i64 = if x[0] as i32 == 0 { 1 } else { 42 };
            let mut b = [0u8; 16];
            b[8..16].copy_from_slice(&res_ns.to_le_bytes());
            put_bytes(core, x[1], &b);
            ret(gate, 0);
        }
        f::GETTIMEOFDAY => {
            let (sec, nsec) = now_realtime();
            let mut b = [0u8; 16];
            b[0..8].copy_from_slice(&sec.to_le_bytes());
            b[8..12].copy_from_slice(&((nsec / 1000) as i32).to_le_bytes());
            put_bytes(core, x[0], &b);
            ret(gate, 0);
        }
        f::TIME => {
            let (sec, _) = now_realtime();
            if x[0] != 0 {
                core.write_u64(x[0], sec as u64);
            }
            ret_i64(gate, sec);
        }
        f::MACH_ABSOLUTE_TIME => {
            let state = cell.borrow();
            ret(gate, state.libsys.clock.ticks());
        }
        f::MACH_TIMEBASE_INFO => {
            let state = cell.borrow();
            let (numer, denom) = state.libsys.clock.timebase();
            let mut b = [0u8; 8];
            b[0..4].copy_from_slice(&numer.to_le_bytes());
            b[4..8].copy_from_slice(&denom.to_le_bytes());
            put_bytes(core, x[0], &b);
            ret(gate, 0);
        }
        f::NANOSLEEP => {
            let bytes = guest_bytes(core, x[0], 16);
            if bytes.len() == 16 {
                let sec = i64::from_le_bytes(bytes[0..8].try_into().unwrap());
                let nsec = i64::from_le_bytes(bytes[8..16].try_into().unwrap());
                let total = (sec.max(0) as u64)
                    .saturating_mul(1_000_000_000)
                    .saturating_add(nsec.max(0) as u64)
                    .min(10_000_000_000);
                std::thread::sleep(std::time::Duration::from_nanos(total));
            }
            if x[1] != 0 {
                put_bytes(core, x[1], &[0u8; 16]);
            }
            ret(gate, 0);
        }
        f::USLEEP => {
            std::thread::sleep(std::time::Duration::from_micros(x[0].min(10_000_000)));
            ret(gate, 0);
        }
        f::SLEEP => {
            std::thread::sleep(std::time::Duration::from_secs(x[0].min(10)));
            ret(gate, 0);
        }
        // --- random ---
        f::ARC4RANDOM => {
            let mut state = cell.borrow_mut();
            ret(gate, state.libsys.next_rand() as u32 as u64);
        }
        f::ARC4RANDOM_BUF => {
            let mut buf = vec![0u8; x[1] as usize];
            let mut state = cell.borrow_mut();
            state.libsys.fill_random(&mut buf);
            put_bytes(core, x[0], &buf);
            ret(gate, 0);
        }
        f::GETENTROPY => {
            let mut buf = vec![0u8; x[1] as usize];
            let mut state = cell.borrow_mut();
            state.libsys.fill_random(&mut buf);
            put_bytes(core, x[0], &buf);
            ret(gate, 0);
        }
        // --- sysinfo ---
        f::SYSCONF => {
            let mut state = cell.borrow_mut();
            match x[0] as i32 {
                3 => ret_i64(gate, 100),
                5 => ret_i64(gate, 10240),
                29 => ret_i64(gate, 16384),
                57 | 58 => ret_i64(gate, 4),
                200 => ret_i64(gate, 524288),
                _ => fail(core, &mut state, gate, EINVAL),
            }
        }
        f::GETPAGESIZE => ret_i64(gate, 16384),
        f::GETPID => ret_i64(gate, std::process::id() as i64),
        f::GETPPID => ret_i64(gate, 1),
        f::GETUID | f::GETEUID => ret_i64(gate, 501),
        f::GETGID | f::GETEGID => ret_i64(gate, 20),
        f::GETHOSTNAME => {
            write_cstr(core, x[0], "iphone", x[1] as usize);
            ret(gate, 0);
        }
        f::UNAME => {
            let fields = [
                "Darwin",
                "iphone",
                "24.0.0",
                "Darwin Kernel Version 24.0.0",
                "iPhone16,1",
            ];
            for (i, field) in fields.iter().enumerate() {
                write_cstr(core, x[0] + (i as u64) * 256, field, 256);
            }
            ret(gate, 0);
        }
        f::SYSCTL => {
            let mut state = cell.borrow_mut();
            fail(core, &mut state, gate, ENOENT);
        }
        f::SYSCTLBYNAME => {
            let name = read_cstr_lossy(core, x[0]);
            let mut state = cell.borrow_mut();
            let (oldp, oldlenp) = (x[1], x[2]);
            let write_i32 = |core: &mut BridgeCore, value: i32| {
                if oldlenp != 0 {
                    let cap = core.read_u64(oldlenp).unwrap_or(0);
                    if cap >= 4 && oldp != 0 {
                        put_bytes(core, oldp, &value.to_le_bytes());
                    }
                    core.write_u64(oldlenp, 4);
                }
            };
            let write_u64 = |core: &mut BridgeCore, value: u64| {
                if oldlenp != 0 {
                    let cap = core.read_u64(oldlenp).unwrap_or(0);
                    if cap >= 8 && oldp != 0 {
                        core.write_u64(oldp, value);
                    }
                    core.write_u64(oldlenp, 8);
                }
            };
            let write_str = |core: &mut BridgeCore, value: &str| {
                if oldlenp != 0 {
                    let cap = core.read_u64(oldlenp).unwrap_or(0) as usize;
                    if oldp != 0 && cap > 0 {
                        write_cstr(core, oldp, value, cap);
                    }
                    core.write_u64(oldlenp, (value.len() + 1) as u64);
                }
            };
            match name.as_str() {
                "hw.ncpu" | "hw.logicalcpu" | "hw.physicalcpu" => {
                    write_i32(core, 4);
                    ret(gate, 0);
                }
                "hw.memsize" => {
                    write_u64(core, 8 * 1024 * 1024 * 1024);
                    ret(gate, 0);
                }
                "hw.pagesize" => {
                    write_i32(core, 16384);
                    ret(gate, 0);
                }
                "kern.osrelease" => {
                    write_str(core, "24.0.0");
                    ret(gate, 0);
                }
                "kern.ostype" => {
                    write_str(core, "Darwin");
                    ret(gate, 0);
                }
                "hw.machine" | "hw.model" => {
                    write_str(core, "iPhone16,1");
                    ret(gate, 0);
                }
                "machdep.cpu.brand_string" => {
                    write_str(core, "Apple A17 Pro");
                    ret(gate, 0);
                }
                "kern.hostname" => {
                    write_str(core, "iphone");
                    ret(gate, 0);
                }
                _ => fail(core, &mut state, gate, ENOENT),
            }
        }
        f::ISSETUGID => ret(gate, 0),
        // --- dl ---
        f::DLOPEN => {
            let mut state = cell.borrow_mut();
            if x[0] == 0 {
                ret(gate, 1);
                return Ok(());
            }
            let path = read_cstr_lossy(core, x[0]);
            let base = path.rsplit('/').next().unwrap_or(&path).to_string();
            let found = core
                .dyld_images
                .iter()
                .position(|img| {
                    img.name == path
                        || img.name.rsplit('/').next().unwrap_or(&img.name) == base
                })
                .map(|i| core.dyld_images[i].name.clone());
            match found {
                Some(name) => {
                    let handle = state.libsys.next_dl;
                    state.libsys.next_dl += 1;
                    state.libsys.dl_handles.insert(handle, name);
                    ret(gate, handle);
                }
                None => {
                    state.libsys.dl_error = format!("dlopen({path}): image not found");
                    ret(gate, 0);
                }
            }
        }
        f::DLSYM => {
            let name = read_cstr_lossy(core, x[1]);
            let state = cell.borrow();
            let lookup = |map: &HashMap<String, u64>| -> Option<u64> {
                map.get(&name)
                    .copied()
                    .or_else(|| map.get(&format!("_{name}")).copied())
            };
            let handle = x[0];
            let addr = if handle == u64::MAX - 1 || handle == 0 {
                lookup(&state.libsys.dl_flat)
            } else if handle == 1 {
                core.dyld_images
                    .first()
                    .and_then(|img| state.libsys.dl_by_image.get(&img.name))
                    .and_then(|map| lookup(map))
                    .or_else(|| lookup(&state.libsys.dl_flat))
            } else if let Some(image_name) = state.libsys.dl_handles.get(&handle) {
                state
                    .libsys
                    .dl_by_image
                    .get(image_name)
                    .and_then(|map| lookup(map))
            } else {
                lookup(&state.libsys.dl_flat)
            };
            drop(state);
            match addr {
                Some(addr) => ret(gate, addr),
                None => {
                    let mut state = cell.borrow_mut();
                    state.libsys.dl_error = format!("dlsym({name}): symbol not found");
                    ret(gate, 0);
                }
            }
        }
        f::DLCLOSE => ret(gate, 0),
        f::DLERROR => {
            let mut state = cell.borrow_mut();
            if state.libsys.dl_error.is_empty() {
                ret(gate, 0);
                return Ok(());
            }
            if state.libsys.dl_error_addr == 0 {
                state.libsys.dl_error_addr = core.data_alloc(512, 1);
            }
            let addr = state.libsys.dl_error_addr;
            let text = std::mem::take(&mut state.libsys.dl_error);
            write_cstr(core, addr, &text, 512);
            ret(gate, addr);
        }
        f::DLADDR => {
            let addr = x[0];
            let state = cell.borrow();
            let image = core
                .dyld_images
                .iter()
                .find(|img| addr >= img.header && addr < img.end.max(img.header + 1))
                .cloned();
            match image {
                Some(img) => {
                    let mut sname = 0u64;
                    let mut saddr = 0u64;
                    if let Some(map) = state.libsys.dl_by_image.get(&img.name) {
                        let mut best: Option<(&String, u64)> = None;
                        for (sym, &sym_addr) in map {
                            if sym_addr <= addr
                                && best.map(|(_, b)| sym_addr > b).unwrap_or(true)
                            {
                                best = Some((sym, sym_addr));
                            }
                        }
                        if let Some((sym, sym_addr)) = best {
                            saddr = sym_addr;
                            let text = sym.clone();
                            drop(state);
                            sname = core.data_alloc(text.len() + 1, 1);
                            write_cstr(core, sname, &text, text.len() + 1);
                        }
                    }
                    let info = x[1];
                    if info != 0 {
                        core.write_u64(info, img.name_addr);
                        core.write_u64(info + 8, img.header);
                        core.write_u64(info + 16, sname);
                        core.write_u64(info + 24, saddr);
                    }
                    ret(gate, 1);
                }
                None => ret(gate, 0),
            }
        }
        // --- pthread ---
        f::PTHREAD_SELF => ret(gate, 1),
        f::PTHREAD_EQUAL => ret(gate, u64::from(x[0] == x[1])),
        f::PTHREAD_KEY_CREATE => {
            let mut state = cell.borrow_mut();
            let key = state.libsys.next_pthread_key;
            state.libsys.next_pthread_key += 1;
            state.libsys.pthread_keys.insert(key, x[1]);
            core.write_u64(x[0], key);
            ret(gate, 0);
        }
        f::PTHREAD_KEY_DELETE => {
            let mut state = cell.borrow_mut();
            state.libsys.pthread_keys.remove(&x[0]);
            state.libsys.pthread_values.remove(&x[0]);
            ret(gate, 0);
        }
        f::PTHREAD_GETSPECIFIC => {
            let state = cell.borrow();
            ret(gate, state.libsys.pthread_values.get(&x[0]).copied().unwrap_or(0));
        }
        f::PTHREAD_SETSPECIFIC => {
            let mut state = cell.borrow_mut();
            if x[1] == 0 {
                state.libsys.pthread_values.remove(&x[0]);
            } else {
                state.libsys.pthread_values.insert(x[0], x[1]);
            }
            ret(gate, 0);
        }
        f::PTHREAD_KEY_INIT_NP => {
            let current = core.read_u64(x[0]).unwrap_or(0);
            if current == 0 {
                let mut state = cell.borrow_mut();
                let key = state.libsys.next_pthread_key;
                state.libsys.next_pthread_key += 1;
                state.libsys.pthread_keys.insert(key, x[1]);
                core.write_u64(x[0], key);
            }
            ret(gate, 0);
        }
        f::PTHREAD_ONCE => {
            let predicate = x[0];
            let init = x[1];
            let should_run = {
                let mut state = cell.borrow_mut();
                if state.libsys.once_done.contains(&predicate)
                    || state.libsys.once_running.contains(&predicate)
                {
                    false
                } else {
                    state.libsys.once_running.insert(predicate);
                    true
                }
            };
            if should_run {
                let result = core.call_guest_fn(init, &[], &[]);
                let mut state = cell.borrow_mut();
                state.libsys.once_running.remove(&predicate);
                state.libsys.once_done.insert(predicate);
                core.write_u64(predicate, 1);
                result?;
            }
            ret(gate, 0);
        }
        f::PTHREAD_MUTEX_INIT | f::PTHREAD_RWLOCK_INIT | f::PTHREAD_COND_INIT => {
            put_bytes(core, x[0], &[0u8; 64]);
            let mut state = cell.borrow_mut();
            state.libsys.mutex_counts.insert(x[0], 0);
            ret(gate, 0);
        }
        f::PTHREAD_MUTEX_LOCK | f::PTHREAD_RWLOCK_RDLOCK | f::PTHREAD_RWLOCK_WRLOCK => {
            let mut state = cell.borrow_mut();
            *state.libsys.mutex_counts.entry(x[0]).or_insert(0) += 1;
            ret(gate, 0);
        }
        f::PTHREAD_MUTEX_TRYLOCK => {
            let mut state = cell.borrow_mut();
            let count = state.libsys.mutex_counts.entry(x[0]).or_insert(0);
            if *count > 0 {
                ret(gate, 16); // EBUSY
            } else {
                *count = 1;
                ret(gate, 0);
            }
        }
        f::PTHREAD_MUTEX_UNLOCK | f::PTHREAD_RWLOCK_UNLOCK => {
            let mut state = cell.borrow_mut();
            let count = state.libsys.mutex_counts.entry(x[0]).or_insert(0);
            *count = count.saturating_sub(1);
            ret(gate, 0);
        }
        f::PTHREAD_MUTEX_DESTROY
        | f::PTHREAD_RWLOCK_DESTROY
        | f::PTHREAD_COND_DESTROY
        | f::PTHREAD_COND_SIGNAL
        | f::PTHREAD_COND_BROADCAST => {
            ret(gate, 0);
        }
        f::PTHREAD_COND_WAIT | f::PTHREAD_COND_TIMEDWAIT => {
            // Single guest thread: no other thread can signal,
            // so waiting would deadlock by construction.
            ret(gate, 0);
        }
        f::PTHREAD_CREATE => {
            ret(gate, EAGAIN as u64);
        }
        f::PTHREAD_JOIN | f::PTHREAD_DETACH => {
            ret(gate, 0);
        }
        f::PTHREAD_EXIT => {
            let mut state = cell.borrow_mut();
            exit_guest(&mut state, core, gate, 0, false);
        }
        f::PTHREAD_MAIN_NP => ret(gate, 1),
        f::PTHREAD_THREADID_NP => {
            if x[1] != 0 {
                core.write_u64(x[1], 1);
            }
            ret(gate, 0);
        }
        f::PTHREAD_GET_STACKADDR_NP => {
            let state = cell.borrow();
            ret(gate, state.libsys.stack_base + state.libsys.stack_size);
        }
        f::PTHREAD_GET_STACKSIZE_NP => {
            let state = cell.borrow();
            ret(gate, state.libsys.stack_size);
        }
        f::PTHREAD_SETNAME_NP => ret(gate, 0),
        f::PTHREAD_GETNAME_NP => {
            write_cstr(core, x[1], "main", x[2] as usize);
            ret(gate, 0);
        }
        f::PTHREAD_ATTR => {
            put_bytes(core, x[0], &[0u8; 64]);
            ret(gate, 0);
        }
        f::SCHED_YIELD => ret(gate, 0),
        f::OS_UNFAIR_LOCK_LOCK => {
            put_bytes(core, x[0], &1u32.to_le_bytes());
            ret(gate, 0);
        }
        f::OS_UNFAIR_LOCK_UNLOCK => {
            put_bytes(core, x[0], &0u32.to_le_bytes());
            ret(gate, 0);
        }
        f::OS_UNFAIR_LOCK_TRYLOCK => {
            let current = core
                .read_bytes(x[0], 4)
                .map(|b| u32::from_le_bytes(b.try_into().unwrap_or([0; 4])))
                .unwrap_or(0);
            if current == 0 {
                put_bytes(core, x[0], &1u32.to_le_bytes());
                ret(gate, 1);
            } else {
                ret(gate, 0);
            }
        }
        f::OS_UNFAIR_LOCK_ASSERT => ret(gate, 0),
        // --- dyld image APIs ---
        f::DYLD_IMAGE_COUNT => ret(gate, core.dyld_images.len() as u64),
        f::DYLD_GET_IMAGE_NAME => {
            ret(
                gate,
                core.dyld_images
                    .get(x[0] as usize)
                    .map(|img| img.name_addr)
                    .unwrap_or(0),
            );
        }
        f::DYLD_GET_IMAGE_HEADER => {
            ret(
                gate,
                core.dyld_images
                    .get(x[0] as usize)
                    .map(|img| img.header)
                    .unwrap_or(0),
            );
        }
        f::DYLD_GET_IMAGE_VMADDR_SLIDE => {
            ret(
                gate,
                core.dyld_images
                    .get(x[0] as usize)
                    .map(|img| img.slide)
                    .unwrap_or(0),
            );
        }
        f::DYLD_REGISTER_ADD_IMAGE => {
            let images: Vec<(u64, u64)> = core
                .dyld_images
                .iter()
                .map(|img| (img.header, img.slide))
                .collect();
            if std::env::var_os("IOS_RUNTIME_TRACE").is_some() {
                eprintln!(
                    "trace: dyld_register_func_for_add_image {:#x} over {} images",
                    x[0],
                    images.len()
                );
            }
            for (header, slide) in images {
                core.call_guest_fn(x[0], &[header, slide], &[])?;
            }
            ret(gate, 0);
        }
        f::DYLD_REGISTER_REMOVE_IMAGE => {
            ret(gate, 0);
        }
        f::DYLD_GET_IMAGE_UUID => {
            match core.dyld_images.get(x[0] as usize) {
                Some(img) => {
                    let mut hash = 0xcbf29ce484222325u64;
                    for byte in img.name.bytes() {
                        hash ^= byte as u64;
                        hash = hash.wrapping_mul(0x100000001b3);
                    }
                    let mut uuid = [0u8; 16];
                    uuid[0..8].copy_from_slice(&hash.to_le_bytes());
                    uuid[8..16].copy_from_slice(&hash.wrapping_mul(0x9e3779b97f4a7c15).to_le_bytes());
                    put_bytes(core, x[1], &uuid);
                    ret(gate, 1);
                }
                None => ret(gate, 0),
            }
        }
        f::DYLD_GET_PROGRAM_SDK_VERSION | f::DYLD_GET_SDK_VERSION | f::DYLD_GET_MIN_OS_VERSION => {
            ret(gate, 18 << 16);
        }
        f::DYLD_IMAGE_PATH_CONTAINING_ADDRESS => {
            ret(
                gate,
                core.dyld_images
                    .iter()
                    .find(|img| x[0] >= img.header && x[0] < img.end.max(img.header + 1))
                    .map(|img| img.name_addr)
                    .unwrap_or(0),
            );
        }
        f::DYLD_FIND_UNWIND_SECTIONS => {
            put_bytes(core, x[1], &[0u8; 40]);
            ret(gate, 0);
        }
        f::DYLD_IS_OBJC_CONSTANT => ret(gate, 0),
        _ => {
            return call_libsys_fn_rest(cell, core, index, gate);
        }
    }
    Ok(())
}

fn file_fd(state: &HleState, file: u64) -> Option<i32> {
    state.libsys.files.get(&file).copied()
}

fn read_file_bytes(
    state: &mut HleState,
    file: u64,
    out: &mut [u8],
) -> i64 {
    let Some(fd) = file_fd(state, file) else {
        return -1;
    };
    let mut filled = 0usize;
    if let Some(pushback) = state.libsys.file_pushback.get_mut(&file) {
        while filled < out.len() && !pushback.is_empty() {
            out[filled] = pushback.remove(0);
            filled += 1;
        }
    }
    if filled < out.len() {
        let n = state.libsys.fd_read(fd, &mut out[filled..]);
        if n < 0 {
            return if filled > 0 { filled as i64 } else { -1 };
        }
        filled += n as usize;
        if n == 0 {
            state.libsys.file_eof.insert(file);
        }
    }
    filled as i64
}

fn write_file_bytes(state: &mut HleState, file: u64, bytes: &[u8]) -> i64 {
    let Some(fd) = file_fd(state, file) else {
        return -1;
    };
    let HleState { libsys, log_lines, .. } = state;
    libsys.fd_write(log_lines, fd, bytes)
}

/// One va_list slot reader (Darwin arm64: variadic args are
/// 8-byte stack slots; va_list points at them).
struct VaCursor {
    addr: u64,
    index: u64,
}

impl VaCursor {
    fn next_u64(&mut self, core: &BridgeCore) -> u64 {
        let value = core.read_u64(self.addr + self.index * 8).unwrap_or(0);
        self.index += 1;
        value
    }

    fn next_i64(&mut self, core: &BridgeCore) -> i64 {
        self.next_u64(core) as i64
    }

    fn next_f64(&mut self, core: &BridgeCore) -> f64 {
        f64::from_bits(self.next_u64(core))
    }
}

fn format_float_g(value: f64, precision: i32, upper: bool, alt: bool) -> String {
    if value.is_nan() {
        return if upper { "NAN".into() } else { "nan".into() };
    }
    if value.is_infinite() {
        return if upper { "INF".into() } else { "inf".into() };
    }
    let prec = if precision < 0 { 6 } else if precision == 0 { 1 } else { precision };
    if value == 0.0 {
        return if alt {
            format!("0.{}", "0".repeat((prec - 1).max(0) as usize))
        } else {
            "0".into()
        };
    }
    let exp = value.abs().log10().floor() as i32;
    if exp >= -4 && exp < prec {
        let decimals = (prec - 1 - exp).max(0) as usize;
        let mut s = format!("{:.*}", decimals, value);
        if !alt {
            if s.contains('.') {
                while s.ends_with('0') {
                    s.pop();
                }
                if s.ends_with('.') {
                    s.pop();
                }
            }
        }
        s
    } else {
        let decimals = (prec - 1).max(0) as usize;
        let raw = format!("{:.*e}", decimals, value);
        let (mantissa, exponent) = raw.split_once('e').unwrap();
        let mut mantissa = mantissa.to_string();
        if !alt && mantissa.contains('.') {
            while mantissa.ends_with('0') {
                mantissa.pop();
            }
            if mantissa.ends_with('.') {
                mantissa.pop();
            }
        }
        let e: i32 = exponent.parse().unwrap_or(0);
        let e_char = if upper { 'E' } else { 'e' };
        format!("{mantissa}{e_char}{e:+03}")
    }
}

fn format_float_e(value: f64, precision: i32, upper: bool, alt: bool) -> String {
    if value.is_nan() {
        return if upper { "NAN".into() } else { "nan".into() };
    }
    if value.is_infinite() {
        return if upper { "INF".into() } else { "inf".into() };
    }
    let prec = if precision < 0 { 6 } else { precision } as usize;
    let raw = format!("{:.*e}", prec, value);
    let (mantissa, exponent) = raw.split_once('e').unwrap();
    let mut mantissa = mantissa.to_string();
    if alt && !mantissa.contains('.') {
        mantissa.push('.');
    }
    let e: i32 = exponent.parse().unwrap_or(0);
    let e_char = if upper { 'E' } else { 'e' };
    format!("{mantissa}{e_char}{e:+03}")
}

fn pad_field(body: String, width: usize, left: bool, zero: bool, sign_prefix: usize) -> String {
    if body.len() >= width {
        return body;
    }
    let pad = width - body.len();
    if left {
        format!("{body}{}", " ".repeat(pad))
    } else if zero {
        let (head, tail) = body.split_at(sign_prefix.min(body.len()));
        format!("{head}{}{tail}", "0".repeat(pad))
    } else {
        format!("{}{body}", " ".repeat(pad))
    }
}

/// C printf engine over a Darwin stack va_list.
fn format_c(core: &mut BridgeCore, fmt_addr: u64, va_addr: u64) -> String {
    let fmt = read_cstr_lossy(core, fmt_addr);
    let bytes = fmt.as_bytes();
    let mut va = VaCursor { addr: va_addr, index: 0 };
    let mut out = String::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] != b'%' {
            // Copy one UTF-8 char.
            let ch_len = utf8_len(bytes[i]);
            let end = (i + ch_len).min(bytes.len());
            out.push_str(&String::from_utf8_lossy(&bytes[i..end]));
            i = end;
            continue;
        }
        i += 1;
        if i >= bytes.len() {
            break;
        }
        if bytes[i] == b'%' {
            out.push('%');
            i += 1;
            continue;
        }
        let mut left = false;
        let mut plus = false;
        let mut space = false;
        let mut alt = false;
        let mut zero = false;
        loop {
            match bytes.get(i) {
                Some(b'-') => left = true,
                Some(b'+') => plus = true,
                Some(b' ') => space = true,
                Some(b'#') => alt = true,
                Some(b'0') => zero = true,
                Some(b'\'') => {}
                _ => break,
            }
            i += 1;
        }
        let mut width: i32 = 0;
        if bytes.get(i) == Some(&b'*') {
            width = va.next_i64(core) as i32;
            i += 1;
            if width < 0 {
                left = true;
                width = -width;
            }
        } else {
            while let Some(&d) = bytes.get(i) {
                if d.is_ascii_digit() {
                    width = width * 10 + (d - b'0') as i32;
                    i += 1;
                } else {
                    break;
                }
            }
        }
        let mut precision: i32 = -1;
        if bytes.get(i) == Some(&b'.') {
            i += 1;
            precision = 0;
            if bytes.get(i) == Some(&b'*') {
                precision = va.next_i64(core) as i32;
                i += 1;
                if precision < 0 {
                    precision = -1;
                }
            } else {
                while let Some(&d) = bytes.get(i) {
                    if d.is_ascii_digit() {
                        precision = precision * 10 + (d - b'0') as i32;
                        i += 1;
                    } else {
                        break;
                    }
                }
            }
        }
        // Length modifiers.
        let mut long = 0u32; // 1 = l/z/t/j, 2 = ll/q, -1 handled below
        let mut short = 0u32;
        loop {
            match bytes.get(i) {
                Some(b'l') => {
                    long += 1;
                    i += 1;
                }
                Some(b'h') => {
                    short += 1;
                    i += 1;
                }
                Some(b'z') | Some(b't') | Some(b'j') | Some(b'q') => {
                    long = 2;
                    i += 1;
                }
                Some(b'L') => {
                    long = 2;
                    i += 1;
                }
                _ => break,
            }
        }
        let conv = match bytes.get(i) {
            Some(&c) => c,
            None => break,
        };
        i += 1;
        let width_usize = width.max(0) as usize;
        match conv {
            b'd' | b'i' => {
                let raw = va.next_i64(core);
                let value = if short >= 2 {
                    raw as i8 as i64
                } else if short == 1 {
                    raw as i16 as i64
                } else if long == 0 {
                    raw as i32 as i64
                } else {
                    raw
                };
                let sign = if value < 0 {
                    "-"
                } else if plus {
                    "+"
                } else if space {
                    " "
                } else {
                    ""
                };
                let mut digits = value.unsigned_abs().to_string();
                if precision >= 0 {
                    zero = false;
                    if value == 0 && precision == 0 {
                        digits.clear();
                    } else if digits.len() < precision as usize {
                        digits = format!("{}{digits}", "0".repeat(precision as usize - digits.len()));
                    }
                }
                let body = format!("{sign}{digits}");
                out.push_str(&pad_field(body, width_usize, left, zero, sign.len()));
            }
            b'u' | b'x' | b'X' | b'o' => {
                let raw = va.next_u64(core);
                let value = if short >= 2 {
                    raw as u8 as u64
                } else if short == 1 {
                    raw as u16 as u64
                } else if long == 0 {
                    raw as u32 as u64
                } else {
                    raw
                };
                let mut digits = match conv {
                    b'u' => value.to_string(),
                    b'x' => format!("{value:x}"),
                    b'X' => format!("{value:X}"),
                    _ => format!("{value:o}"),
                };
                let prefix = if alt && value != 0 {
                    match conv {
                        b'x' => "0x",
                        b'X' => "0X",
                        b'o' => "0",
                        _ => "",
                    }
                } else {
                    ""
                };
                if precision >= 0 {
                    zero = false;
                    if value == 0 && precision == 0 {
                        digits.clear();
                    } else if digits.len() < precision as usize {
                        digits = format!("{}{digits}", "0".repeat(precision as usize - digits.len()));
                    }
                }
                let body = format!("{prefix}{digits}");
                out.push_str(&pad_field(body, width_usize, left, zero, prefix.len()));
            }
            b'c' => {
                let value = va.next_u64(core) as u8;
                let body = (value as char).to_string();
                out.push_str(&pad_field(body, width_usize, left, false, 0));
            }
            b's' => {
                let addr = va.next_u64(core);
                let mut text = if addr == 0 {
                    "(null)".to_string()
                } else {
                    read_cstr_lossy(core, addr)
                };
                if precision >= 0 {
                    text.truncate(precision as usize);
                }
                out.push_str(&pad_field(text, width_usize, left, false, 0));
            }
            b'p' => {
                let addr = va.next_u64(core);
                let body = format!("{addr:#x}");
                out.push_str(&pad_field(body, width_usize, left, zero, 2));
            }
            b'f' | b'F' => {
                let value = va.next_f64(core);
                let upper = conv == b'F';
                let body = if value.is_nan() {
                    if upper { "NAN".into() } else { "nan".into() }
                } else if value.is_infinite() {
                    if upper { "INF".into() } else { "inf".into() }
                } else {
                    let prec = if precision < 0 { 6 } else { precision } as usize;
                    let mut s = format!("{:.*}", prec, value);
                    if alt && !s.contains('.') {
                        s.push('.');
                    }
                    s
                };
                let sign_len = usize::from(body.starts_with('-'));
                let body = if !body.starts_with('-') && (plus || space) && value.is_finite() {
                    format!("{}{body}", if plus { "+" } else { " " })
                } else {
                    body
                };
                let zero_ok = zero && value.is_finite();
                out.push_str(&pad_field(body, width_usize, left, zero_ok, sign_len));
            }
            b'e' | b'E' => {
                let value = va.next_f64(core);
                let body = format_float_e(value, precision, conv == b'E', alt);
                let sign_len = usize::from(body.starts_with('-'));
                let body = if !body.starts_with('-') && (plus || space) && value.is_finite() {
                    format!("{}{body}", if plus { "+" } else { " " })
                } else {
                    body
                };
                out.push_str(&pad_field(body, width_usize, left, zero && value.is_finite(), sign_len));
            }
            b'g' | b'G' => {
                let value = va.next_f64(core);
                let body = format_float_g(value, precision, conv == b'G', alt);
                let sign_len = usize::from(body.starts_with('-'));
                let body = if !body.starts_with('-') && (plus || space) && value.is_finite() {
                    format!("{}{body}", if plus { "+" } else { " " })
                } else {
                    body
                };
                out.push_str(&pad_field(body, width_usize, left, zero && value.is_finite(), sign_len));
            }
            b'a' | b'A' => {
                let value = va.next_f64(core);
                let upper = conv == b'A';
                let body = if value == 0.0 {
                    if upper { "0X0P+0".into() } else { "0x0p+0".into() }
                } else if !value.is_finite() {
                    if value.is_nan() {
                        if upper { "NAN".into() } else { "nan".into() }
                    } else if upper {
                        "INF".into()
                    } else {
                        "inf".into()
                    }
                } else {
                    let bits = value.to_bits();
                    let sign = if bits >> 63 != 0 { "-" } else { "" };
                    let exp = ((bits >> 52) & 0x7ff) as i32 - 1023;
                    let frac = bits & ((1u64 << 52) - 1);
                    let prec = if precision < 0 { 13 } else { precision } as usize;
                    let hex = format!("{frac:013x}");
                    let hex = &hex[..prec.min(13)];
                    if upper {
                        format!("{sign}0X1.{hex}P{exp:+}", hex = hex.to_uppercase())
                    } else {
                        format!("{sign}0x1.{hex}p{exp:+}")
                    }
                };
                out.push_str(&pad_field(body, width_usize, left, false, 0));
            }
            b'n' => {
                let addr = va.next_u64(core);
                if addr != 0 {
                    put_bytes(core, addr, &(out.len() as i32).to_le_bytes());
                }
            }
            _ => {
                out.push('%');
                out.push(conv as char);
            }
        }
    }
    out
}

fn utf8_len(first: u8) -> usize {
    if first < 0x80 {
        1
    } else if first >> 5 == 0b110 {
        2
    } else if first >> 4 == 0b1110 {
        3
    } else {
        4
    }
}

fn strerror_text(errno: i32) -> &'static str {
    match errno {
        1 => "Operation not permitted",
        2 => "No such file or directory",
        3 => "No such process",
        4 => "Interrupted system call",
        5 => "Input/output error",
        6 => "Device not configured",
        9 => "Bad file descriptor",
        11 => "Resource deadlock avoided",
        12 => "Cannot allocate memory",
        13 => "Permission denied",
        16 => "Resource busy",
        17 => "File exists",
        20 => "Not a directory",
        21 => "Is a directory",
        22 => "Invalid argument",
        24 => "Too many open files",
        25 => "Inappropriate ioctl for device",
        28 => "No space left on device",
        30 => "Read-only file system",
        32 => "Broken pipe",
        35 => "Resource temporarily unavailable",
        36 => "Operation now in progress",
        39 => "Directory not empty",
        40 => "Too many levels of symbolic links",
        66 => "Directory not empty",
        78 => "Function not implemented",
        _ => "Unknown error",
    }
}

fn parse_int_prefix(text: &str, base: u32) -> (i128, usize, bool) {
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() && (bytes[i] as char).is_whitespace() {
        i += 1;
    }
    let mut negative = false;
    if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
        negative = bytes[i] == b'-';
        i += 1;
    }
    let mut radix = base;
    if radix == 0 || radix == 16 {
        if i + 1 < bytes.len() && bytes[i] == b'0' && (bytes[i + 1] == b'x' || bytes[i + 1] == b'X') {
            radix = 16;
            i += 2;
        } else if radix == 0 {
            radix = if i < bytes.len() && bytes[i] == b'0' { 8 } else { 10 };
        }
    }
    let mut value: i128 = 0;
    let mut any = false;
    while i < bytes.len() {
        let digit = (bytes[i] as char).to_digit(radix);
        match digit {
            Some(d) => {
                value = value.saturating_mul(radix as i128).saturating_add(d as i128);
                any = true;
                i += 1;
            }
            None => break,
        }
    }
    if negative {
        value = -value;
    }
    (value, if any { i } else { 0 }, any)
}

fn parse_float_prefix(text: &str) -> (f64, usize) {
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() && (bytes[i] as char).is_whitespace() {
        i += 1;
    }
    let start = i;
    if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
        i += 1;
    }
    let rest = &text[i..];
    if rest.to_lowercase().starts_with("inf") {
        let value = if text[start..].starts_with('-') {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        };
        return (value, i + 3);
    }
    if rest.to_lowercase().starts_with("nan") {
        return (f64::NAN, i + 3);
    }
    let mut seen_digit = false;
    let mut seen_dot = false;
    while i < bytes.len() {
        let c = bytes[i] as char;
        if c.is_ascii_digit() {
            seen_digit = true;
            i += 1;
        } else if c == '.' && !seen_dot {
            seen_dot = true;
            i += 1;
        } else {
            break;
        }
    }
    if seen_digit && i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
        let mut j = i + 1;
        if j < bytes.len() && (bytes[j] == b'+' || bytes[j] == b'-') {
            j += 1;
        }
        let exp_start = j;
        while j < bytes.len() && (bytes[j] as char).is_ascii_digit() {
            j += 1;
        }
        if j > exp_start {
            i = j;
        }
    }
    if !seen_digit {
        return (0.0, 0);
    }
    let value: f64 = text[start..i].parse().unwrap_or(0.0);
    (value, i)
}

fn call_libsys_fn_rest(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    index: u32,
    gate: &mut DirectGate,
) -> Result<(), BridgeError> {
    use libsys_fn as f;
    let x = gate.x;
    match index {
        // --- stdio ---
        f::FWRITE => {
            let bytes = guest_bytes(core, x[0], (x[1] * x[2]) as usize);
            let mut state = cell.borrow_mut();
            let n = write_file_bytes(&mut state, x[3], &bytes);
            if n < 0 || x[1] == 0 {
                ret(gate, 0);
            } else {
                ret(gate, n as u64 / x[1]);
            }
        }
        f::FREAD => {
            let mut buf = vec![0u8; (x[1] * x[2]) as usize];
            let mut state = cell.borrow_mut();
            let n = read_file_bytes(&mut state, x[3], &mut buf);
            if n > 0 {
                put_bytes(core, x[0], &buf[..n as usize]);
            }
            if n < 0 || x[1] == 0 {
                ret(gate, 0);
            } else {
                ret(gate, n as u64 / x[1]);
            }
        }
        f::FPUTS => {
            let text = read_cstr_lossy(core, x[0]);
            let mut state = cell.borrow_mut();
            let n = write_file_bytes(&mut state, x[1], text.as_bytes());
            ret_i64(gate, if n < 0 { -1 } else { 0 });
        }
        f::FPUTC => {
            let mut state = cell.borrow_mut();
            let n = write_file_bytes(&mut state, x[1], &[x[0] as u8]);
            ret_i64(gate, if n < 0 { -1 } else { x[0] as i64 & 0xff });
        }
        f::PUTCHAR => {
            let mut state = cell.borrow_mut();
            state.libsys.ensure_files(core);
            let stdout = state.libsys.stdout_file;
            let n = write_file_bytes(&mut state, stdout, &[x[0] as u8]);
            ret_i64(gate, if n < 0 { -1 } else { x[0] as i64 & 0xff });
        }
        f::PUTS => {
            let mut text = read_cstr_lossy(core, x[0]);
            text.push('\n');
            let mut state = cell.borrow_mut();
            state.libsys.ensure_files(core);
            let stdout = state.libsys.stdout_file;
            let n = write_file_bytes(&mut state, stdout, text.as_bytes());
            ret_i64(gate, if n < 0 { -1 } else { 0 });
        }
        f::FFLUSH => {
            let mut state = cell.borrow_mut();
            let HleState { libsys, log_lines, .. } = &mut *state;
            libsys.flush_partials(log_lines);
            ret(gate, 0);
        }
        f::FOPEN => {
            let path = read_cstr_lossy(core, x[0]);
            let mode = read_cstr_lossy(core, x[1]);
            let mut flags: u32 = if mode.starts_with('w') {
                1 | 0x200 | 0x400
            } else if mode.starts_with('a') {
                1 | 0x200 | 0x8
            } else {
                0
            };
            if mode.contains('+') {
                flags = (flags & !0x3) | 2;
            }
            let mut state = cell.borrow_mut();
            match open_guest_path(&mut state, &path, flags) {
                Ok(fd) => {
                    let file = state.libsys.file_for_fd(core, fd);
                    ret(gate, file);
                }
                Err(e) => {
                    state.libsys.set_errno(core, e);
                    ret(gate, 0);
                }
            }
        }
        f::FCLOSE => {
            let mut state = cell.borrow_mut();
            match state.libsys.files.remove(&x[0]) {
                Some(fd) => {
                    state.libsys.fds.remove(&fd);
                    ret(gate, 0);
                }
                None => ret_i64(gate, -1),
            }
        }
        f::FSEEK => {
            let mut state = cell.borrow_mut();
            let Some(fd) = file_fd(&state, x[0]) else {
                ret_i64(gate, -1);
                return Ok(());
            };
            state.libsys.file_pushback.remove(&x[0]);
            state.libsys.file_eof.remove(&x[0]);
            match state.libsys.fds.get_mut(&fd) {
                Some(Fd::File(file)) => {
                    let pos = match x[2] as i32 {
                        0 => SeekFrom::Start((x[1] as i64).max(0) as u64),
                        1 => SeekFrom::Current(x[1] as i64),
                        _ => SeekFrom::End(x[1] as i64),
                    };
                    match file.seek(pos) {
                        Ok(_) => ret(gate, 0),
                        Err(_) => ret_i64(gate, -1),
                    }
                }
                _ => ret(gate, 0),
            }
        }
        f::FTELL => {
            let mut state = cell.borrow_mut();
            let Some(fd) = file_fd(&state, x[0]) else {
                ret_i64(gate, -1);
                return Ok(());
            };
            let pushback = state
                .libsys
                .file_pushback
                .get(&x[0])
                .map(|v| v.len() as i64)
                .unwrap_or(0);
            match state.libsys.fds.get_mut(&fd) {
                Some(Fd::File(file)) => match file.stream_position() {
                    Ok(p) => ret_i64(gate, p as i64 - pushback),
                    Err(_) => ret_i64(gate, -1),
                },
                _ => ret_i64(gate, 0),
            }
        }
        f::REWIND => {
            gate.x[1] = 0;
            gate.x[2] = 0;
            return call_libsys_fn_rest(cell, core, f::FSEEK, gate);
        }
        f::FGETS => {
            let size = x[1] as usize;
            if size == 0 {
                ret(gate, 0);
                return Ok(());
            }
            let mut buf: Vec<u8> = Vec::new();
            let mut state = cell.borrow_mut();
            while buf.len() + 1 < size {
                let mut one = [0u8; 1];
                let n = read_file_bytes(&mut state, x[2], &mut one);
                if n <= 0 {
                    break;
                }
                buf.push(one[0]);
                if one[0] == b'\n' {
                    break;
                }
            }
            if buf.is_empty() {
                ret(gate, 0);
            } else {
                buf.push(0);
                put_bytes(core, x[0], &buf);
                ret(gate, x[0]);
            }
        }
        f::FGETC => {
            let mut one = [0u8; 1];
            let mut state = cell.borrow_mut();
            let n = read_file_bytes(&mut state, x[0], &mut one);
            if n <= 0 {
                ret_i64(gate, -1);
            } else {
                ret_i64(gate, one[0] as i64);
            }
        }
        f::UNGETC => {
            let mut state = cell.borrow_mut();
            if x[0] as i64 == -1 {
                ret_i64(gate, -1);
                return Ok(());
            }
            state
                .libsys
                .file_pushback
                .entry(x[1])
                .or_default()
                .insert(0, x[0] as u8);
            state.libsys.file_eof.remove(&x[1]);
            ret_i64(gate, x[0] as i64 & 0xff);
        }
        f::FEOF => {
            let state = cell.borrow();
            ret(gate, u64::from(state.libsys.file_eof.contains(&x[0])));
        }
        f::FERROR => ret(gate, 0),
        f::CLEARERR => {
            let mut state = cell.borrow_mut();
            state.libsys.file_eof.remove(&x[0]);
            ret(gate, 0);
        }
        f::FILENO => {
            let state = cell.borrow();
            match file_fd(&state, x[0]) {
                Some(fd) => ret_i64(gate, fd as i64),
                None => ret_i64(gate, -1),
            }
        }
        f::PRINTF => {
            let text = format_c(core, x[0], gate.sp);
            let mut state = cell.borrow_mut();
            let HleState { libsys, log_lines, .. } = &mut *state;
            libsys.ensure_files(core);
            let n = libsys.fd_write(log_lines, 1, text.as_bytes());
            ret_i64(gate, if n < 0 { -1 } else { text.len() as i64 });
        }
        f::VPRINTF => {
            let text = format_c(core, x[0], x[1]);
            let mut state = cell.borrow_mut();
            let HleState { libsys, log_lines, .. } = &mut *state;
            libsys.ensure_files(core);
            let n = libsys.fd_write(log_lines, 1, text.as_bytes());
            ret_i64(gate, if n < 0 { -1 } else { text.len() as i64 });
        }
        f::FPRINTF => {
            let text = format_c(core, x[1], gate.sp);
            let mut state = cell.borrow_mut();
            let n = write_file_bytes(&mut state, x[0], text.as_bytes());
            ret_i64(gate, if n < 0 { -1 } else { text.len() as i64 });
        }
        f::VFPRINTF => {
            let text = format_c(core, x[1], x[2]);
            let mut state = cell.borrow_mut();
            let n = write_file_bytes(&mut state, x[0], text.as_bytes());
            ret_i64(gate, if n < 0 { -1 } else { text.len() as i64 });
        }
        f::SPRINTF => {
            let text = format_c(core, x[1], gate.sp);
            write_cstr(core, x[0], &text, text.len() + 1);
            ret_i64(gate, text.len() as i64);
        }
        f::VSPRINTF => {
            let text = format_c(core, x[1], x[2]);
            write_cstr(core, x[0], &text, text.len() + 1);
            ret_i64(gate, text.len() as i64);
        }
        f::SNPRINTF => {
            let text = format_c(core, x[2], gate.sp);
            write_cstr(core, x[0], &text, x[1] as usize);
            ret_i64(gate, text.len() as i64);
        }
        f::VSNPRINTF => {
            let text = format_c(core, x[2], x[3]);
            write_cstr(core, x[0], &text, x[1] as usize);
            ret_i64(gate, text.len() as i64);
        }
        f::ASPRINTF => {
            let text = format_c(core, x[1], gate.sp);
            let mut state = cell.borrow_mut();
            let addr = state.libsys.heap_alloc(core, text.len() as u64 + 1, 16);
            if addr == 0 {
                ret_i64(gate, -1);
            } else {
                write_cstr(core, addr, &text, text.len() + 1);
                core.write_u64(x[0], addr);
                ret_i64(gate, text.len() as i64);
            }
        }
        f::VASPRINTF => {
            let text = format_c(core, x[1], x[2]);
            let mut state = cell.borrow_mut();
            let addr = state.libsys.heap_alloc(core, text.len() as u64 + 1, 16);
            if addr == 0 {
                ret_i64(gate, -1);
            } else {
                write_cstr(core, addr, &text, text.len() + 1);
                core.write_u64(x[0], addr);
                ret_i64(gate, text.len() as i64);
            }
        }
        f::DPRINTF => {
            let text = format_c(core, x[1], gate.sp);
            let mut state = cell.borrow_mut();
            let HleState { libsys, log_lines, .. } = &mut *state;
            let n = libsys.fd_write(log_lines, x[0] as i32, text.as_bytes());
            ret_i64(gate, if n < 0 { -1 } else { text.len() as i64 });
        }
        f::VDPRINTF => {
            let text = format_c(core, x[1], x[2]);
            let mut state = cell.borrow_mut();
            let HleState { libsys, log_lines, .. } = &mut *state;
            let n = libsys.fd_write(log_lines, x[0] as i32, text.as_bytes());
            ret_i64(gate, if n < 0 { -1 } else { text.len() as i64 });
        }
        // --- strings ---
        f::STRCMP | f::STRNCMP => {
            // Byte-wise compare over raw guest memory:
            // strncmp buffers may be non-terminated
            // StringRefs, so never read past the limit
            // and never require valid UTF-8.
            let limit = if index == f::STRNCMP {
                x[2] as usize
            } else {
                usize::MAX
            };
            let mut result = 0i64;
            let mut i = 0usize;
            while i < limit {
                let ca = guest_byte(core, x[0] + i as u64);
                let cb = guest_byte(core, x[1] + i as u64);
                if ca != cb {
                    result = ca as i64 - cb as i64;
                    break;
                }
                if ca == 0 {
                    break;
                }
                i += 1;
            }
            ret_i64(gate, result);
        }
        f::STRCHR | f::STRRCHR => {
            let text = read_cstr_lossy(core, x[0]);
            let needle = x[1] as u8;
            let found = if needle == 0 {
                Some(text.len())
            } else if index == f::STRCHR {
                text.as_bytes().iter().position(|&c| c == needle)
            } else {
                text.as_bytes().iter().rposition(|&c| c == needle)
            };
            match found {
                Some(pos) => ret(gate, x[0] + pos as u64),
                None => ret(gate, 0),
            }
        }
        f::STRSTR => {
            let haystack = read_cstr_lossy(core, x[0]);
            let needle = read_cstr_lossy(core, x[1]);
            match haystack.find(&needle) {
                Some(pos) => ret(gate, x[0] + pos as u64),
                None => ret(gate, 0),
            }
        }
        f::STRCPY => {
            let src = read_cstr_lossy(core, x[1]);
            write_cstr(core, x[0], &src, src.len() + 1);
            ret(gate, x[0]);
        }
        f::STRNCPY => {
            let src = read_cstr_lossy(core, x[1]);
            let n = x[2] as usize;
            let mut buf = vec![0u8; n];
            let copy = src.len().min(n);
            buf[..copy].copy_from_slice(&src.as_bytes()[..copy]);
            put_bytes(core, x[0], &buf);
            ret(gate, x[0]);
        }
        f::STRCAT | f::STRNCAT => {
            let dst = read_cstr_lossy(core, x[0]);
            let src = read_cstr_lossy(core, x[1]);
            let src = if index == f::STRNCAT {
                src.chars().take(x[2] as usize).collect::<String>()
            } else {
                src
            };
            let combined = format!("{dst}{src}");
            write_cstr(core, x[0], &combined, combined.len() + 1);
            ret(gate, x[0]);
        }
        f::STRDUP | f::STRNDUP => {
            let src = read_cstr_lossy(core, x[0]);
            let src = if index == f::STRNDUP {
                src.chars().take(x[1] as usize).collect::<String>()
            } else {
                src
            };
            let mut state = cell.borrow_mut();
            let addr = state.libsys.heap_alloc(core, src.len() as u64 + 1, 16);
            if addr != 0 {
                write_cstr(core, addr, &src, src.len() + 1);
            }
            ret(gate, addr);
        }
        f::STRLEN => {
            ret(gate, read_cstr_bytes(core, x[0], usize::MAX).len() as u64);
        }
        f::MEMCHR => {
            let bytes = guest_bytes(core, x[0], x[2] as usize);
            match bytes.iter().position(|&c| c == x[1] as u8) {
                Some(pos) => ret(gate, x[0] + pos as u64),
                None => ret(gate, 0),
            }
        }
        f::MEMCPY | f::MEMMOVE => {
            let bytes = guest_bytes(core, x[1], x[2] as usize);
            put_bytes(core, x[0], &bytes);
            ret(gate, x[0]);
        }
        f::MEMSET => {
            let buf = vec![x[1] as u8; x[2] as usize];
            put_bytes(core, x[0], &buf);
            ret(gate, x[0]);
        }
        f::MEMCMP => {
            let a = guest_bytes(core, x[0], x[2] as usize);
            let b = guest_bytes(core, x[1], x[2] as usize);
            let mut result = 0i64;
            for i in 0..a.len().min(b.len()) {
                if a[i] != b[i] {
                    result = a[i] as i64 - b[i] as i64;
                    break;
                }
            }
            ret_i64(gate, result);
        }
        f::BZERO => {
            let buf = vec![0u8; x[1] as usize];
            put_bytes(core, x[0], &buf);
            ret(gate, 0);
        }
        f::MEMSET_PATTERN16 => {
            let pattern = guest_bytes(core, x[1], 16);
            let len = x[2] as usize;
            let mut buf = Vec::with_capacity(len);
            while buf.len() < len {
                buf.extend_from_slice(&pattern);
            }
            buf.truncate(len);
            put_bytes(core, x[0], &buf);
            ret(gate, 0);
        }
        f::STRERROR => {
            let mut state = cell.borrow_mut();
            if state.libsys.strerror_buf == 0 {
                state.libsys.strerror_buf = core.data_alloc(128, 1);
            }
            let addr = state.libsys.strerror_buf;
            write_cstr(core, addr, strerror_text(x[0] as i32), 128);
            ret(gate, addr);
        }
        f::STRERROR_R => {
            write_cstr(core, x[1], strerror_text(x[0] as i32), x[2] as usize);
            ret(gate, 0);
        }
        f::STRTOL | f::STRTOLL | f::STRTOUL => {
            let text = read_cstr_lossy(core, x[0]);
            let (value, consumed, any) = parse_int_prefix(&text, x[2] as u32);
            if x[1] != 0 {
                core.write_u64(x[1], x[0] + consumed as u64);
            }
            if index == f::STRTOUL {
                ret(gate, value as u64);
            } else if index == f::STRTOL {
                ret_i64(gate, value.clamp(i32::MIN as i128, i32::MAX as i128) as i64);
            } else {
                ret_i64(gate, value.clamp(i64::MIN as i128, i64::MAX as i128) as i64);
            }
            if !any {
                let mut state = cell.borrow_mut();
                state.libsys.set_errno(core, EINVAL);
            }
        }
        f::STRTOD => {
            let text = read_cstr_lossy(core, x[0]);
            let (value, consumed) = parse_float_prefix(&text);
            if x[1] != 0 {
                core.write_u64(x[1], x[0] + consumed as u64);
            }
            ret_f64(gate, value);
        }
        f::ATOI => {
            let text = read_cstr_lossy(core, x[0]);
            let (value, _, _) = parse_int_prefix(&text, 10);
            ret_i64(gate, value as i32 as i64);
        }
        f::ATOF => {
            let text = read_cstr_lossy(core, x[0]);
            let (value, _) = parse_float_prefix(&text);
            ret_f64(gate, value);
        }
        f::QSORT => {
            let (base, nmemb, size, compar) = (x[0], x[1] as usize, x[2] as usize, x[3]);
            if nmemb > 1 && size > 0 && compar != 0 {
                let bytes = guest_bytes(core, base, nmemb * size);
                let mut indices: Vec<usize> = (0..nmemb).collect();
                let mut failure: Option<BridgeError> = None;
                indices.sort_by(|&a, &b| {
                    if failure.is_some() {
                        return std::cmp::Ordering::Equal;
                    }
                    match core.call_guest_fn(
                        compar,
                        &[base + (a * size) as u64, base + (b * size) as u64],
                        &[],
                    ) {
                        Ok(v) => (v as i64).cmp(&0),
                        Err(e) => {
                            failure = Some(e);
                            std::cmp::Ordering::Equal
                        }
                    }
                });
                if let Some(e) = failure {
                    return Err(e);
                }
                let mut sorted = Vec::with_capacity(bytes.len());
                for &idx in &indices {
                    sorted.extend_from_slice(&bytes[idx * size..(idx + 1) * size]);
                }
                put_bytes(core, base, &sorted);
            }
            ret(gate, 0);
        }
        f::BSEARCH => {
            let (key, base, nmemb, size, compar) =
                (x[0], x[1], x[2] as usize, x[3] as usize, x[4]);
            let mut lo = 0usize;
            let mut hi = nmemb;
            let mut found = 0u64;
            while lo < hi {
                let mid = (lo + hi) / 2;
                let elem = base + (mid * size) as u64;
                let cmp = core.call_guest_fn(compar, &[key, elem], &[])? as i64;
                match cmp.cmp(&0) {
                    std::cmp::Ordering::Equal => {
                        found = elem;
                        break;
                    }
                    std::cmp::Ordering::Less => hi = mid,
                    std::cmp::Ordering::Greater => lo = mid + 1,
                }
            }
            ret(gate, found);
        }
        f::BLOCK_COPY => {
            ret(gate, core.copy_block(x[0])?);
        }
        f::BLOCK_RELEASE => {
            core.release_block(x[0])?;
            ret(gate, 0);
        }
        _ => {
            return call_libsys_fn_tail(cell, core, index, gate);
        }
    }
    Ok(())
}

fn make_dispatch_data(state: &mut HleState, core: &mut BridgeCore, bytes: Vec<u8>) -> u64 {
    let addr = core.data_alloc(32, 8);
    state.libsys.dispatch_data.insert(addr, bytes);
    addr
}

fn dispatch_data_bytes(state: &HleState, addr: u64) -> Vec<u8> {
    state
        .libsys
        .dispatch_data
        .get(&addr)
        .cloned()
        .unwrap_or_default()
}

fn heap_buffer_for(
    state: &mut HleState,
    core: &mut BridgeCore,
    bytes: &[u8],
) -> u64 {
    let addr = state.libsys.heap_alloc(core, bytes.len().max(1) as u64, 16);
    if addr != 0 && !bytes.is_empty() {
        put_bytes(core, addr, bytes);
    }
    addr
}

fn run_block_arg(core: &mut BridgeCore, block: u64, args: &[u64]) -> Result<(), BridgeError> {
    if block == 0 {
        return Ok(());
    }
    let copied = core.copy_block(block)?;
    core.call_guest_block(copied, args, &[])?;
    Ok(())
}

#[derive(Clone, Copy)]
struct CmTime {
    value: i64,
    timescale: i32,
    flags: u32,
    epoch: i64,
}

const CMTIME_VALID: u32 = 1;
const CMTIME_POS_INF: u32 = 5;
const CMTIME_NEG_INF: u32 = 9;
const CMTIME_INDEFINITE: u32 = 17;

fn read_cmtime(core: &BridgeCore, addr: u64) -> CmTime {
    let b = guest_bytes(core, addr, 24);
    if b.len() < 24 {
        return CmTime { value: 0, timescale: 0, flags: 0, epoch: 0 };
    }
    CmTime {
        value: i64::from_le_bytes(b[0..8].try_into().unwrap()),
        timescale: i32::from_le_bytes(b[8..12].try_into().unwrap()),
        flags: u32::from_le_bytes(b[12..16].try_into().unwrap()),
        epoch: i64::from_le_bytes(b[16..24].try_into().unwrap()),
    }
}

fn write_cmtime(core: &mut BridgeCore, addr: u64, time: CmTime) {
    put_bytes(
        core,
        addr,
        &cmtime_bytes(time.value, time.timescale, time.flags, time.epoch),
    );
}

fn cmtime_invalid() -> CmTime {
    CmTime { value: 0, timescale: 0, flags: 0, epoch: 0 }
}

fn cmtime_seconds(time: CmTime) -> f64 {
    if time.flags & CMTIME_VALID == 0 {
        return f64::NAN;
    }
    if time.flags == CMTIME_POS_INF {
        return f64::INFINITY;
    }
    if time.flags == CMTIME_NEG_INF {
        return f64::NEG_INFINITY;
    }
    if time.flags == CMTIME_INDEFINITE {
        return f64::NAN;
    }
    if time.timescale == 0 {
        return 0.0;
    }
    time.value as f64 / time.timescale as f64
}

fn gcd_i128(mut a: i128, mut b: i128) -> i128 {
    a = a.abs();
    b = b.abs();
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a.max(1)
}

fn cmtime_add(a: CmTime, b: CmTime, subtract: bool) -> CmTime {
    if a.flags & CMTIME_VALID == 0 || b.flags & CMTIME_VALID == 0 {
        return cmtime_invalid();
    }
    if a.flags != CMTIME_VALID || b.flags != CMTIME_VALID {
        return cmtime_invalid();
    }
    if a.epoch != b.epoch {
        return cmtime_invalid();
    }
    let ta = if a.timescale == 0 { 1 } else { a.timescale as i128 };
    let tb = if b.timescale == 0 { 1 } else { b.timescale as i128 };
    let lcm = ta / gcd_i128(ta, tb) * tb;
    let va = a.value as i128 * (lcm / ta);
    let vb = b.value as i128 * (lcm / tb);
    let total = if subtract { va - vb } else { va + vb };
    if total > i64::MAX as i128 || total < i64::MIN as i128 || lcm > i32::MAX as i128 {
        return cmtime_invalid();
    }
    CmTime {
        value: total as i64,
        timescale: lcm as i32,
        flags: CMTIME_VALID,
        epoch: a.epoch,
    }
}

fn cmtime_compare(a: CmTime, b: CmTime) -> i64 {
    let sa = cmtime_seconds(a);
    let sb = cmtime_seconds(b);
    if sa.is_nan() && sb.is_nan() {
        return 0;
    }
    if sa.is_nan() {
        return -1;
    }
    if sb.is_nan() {
        return 1;
    }
    if a.flags == CMTIME_VALID && b.flags == CMTIME_VALID && a.timescale != 0 && b.timescale != 0 {
        let left = a.value as i128 * b.timescale as i128;
        let right = b.value as i128 * a.timescale as i128;
        return left.cmp(&right) as i64;
    }
    sa.partial_cmp(&sb).map(|o| o as i64).unwrap_or(0)
}

fn read_cmtime_range(core: &BridgeCore, addr: u64) -> (CmTime, CmTime) {
    (read_cmtime(core, addr), read_cmtime(core, addr + 24))
}

fn write_cmtime_range(core: &mut BridgeCore, addr: u64, start: CmTime, duration: CmTime) {
    write_cmtime(core, addr, start);
    write_cmtime(core, addr + 24, duration);
}

fn call_libsys_fn_tail(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    index: u32,
    gate: &mut DirectGate,
) -> Result<(), BridgeError> {
    use libsys_fn as f;
    let x = gate.x;
    match index {
        // --- dispatch extras ---
        f::DISPATCH_APPLY => {
            let iterations = x[0];
            let block = x[2];
            if block != 0 {
                let copied = core.copy_block(block)?;
                for i in 0..iterations {
                    core.call_guest_block(copied, &[i], &[])?;
                }
            }
            ret(gate, 0);
        }
        f::DISPATCH_BARRIER => {
            run_block_arg(core, x[1], &[])?;
            ret(gate, 0);
        }
        f::DISPATCH_DATA_CREATE => {
            let bytes = guest_bytes(core, x[0], x[1] as usize);
            let mut state = cell.borrow_mut();
            let destructor = x[3];
            let free_stub = core.stub_addr(
                objc_runtime::direct::kind::C_FN,
                f::DISPATCH_DATA_DESTRUCTOR_FREE as u64,
            );
            let munmap_stub = core.stub_addr(
                objc_runtime::direct::kind::C_FN,
                f::DISPATCH_DATA_DESTRUCTOR_MUNMAP as u64,
            );
            if (destructor == free_stub || destructor == munmap_stub) && x[0] != 0 {
                state.libsys.heap_free_block(x[0]);
            }
            let addr = make_dispatch_data(&mut state, core, bytes);
            ret(gate, addr);
        }
        f::DISPATCH_DATA_GET_SIZE => {
            let state = cell.borrow();
            ret(gate, dispatch_data_bytes(&state, x[0]).len() as u64);
        }
        f::DISPATCH_DATA_COPY_REGION => {
            let mut state = cell.borrow_mut();
            let bytes = dispatch_data_bytes(&state, x[0]);
            let offset = x[1] as usize;
            if offset >= bytes.len() {
                if x[2] != 0 {
                    core.write_u64(x[2], 0);
                }
                let empty = make_dispatch_data(&mut state, core, Vec::new());
                ret(gate, empty);
                return Ok(());
            }
            let region = bytes[offset..].to_vec();
            let buffer = heap_buffer_for(&mut state, core, &region);
            if x[2] != 0 {
                core.write_u64(x[2], buffer);
            }
            let addr = make_dispatch_data(&mut state, core, region);
            ret(gate, addr);
        }
        f::DISPATCH_DATA_CREATE_CONCAT => {
            let mut state = cell.borrow_mut();
            let mut bytes = dispatch_data_bytes(&state, x[0]);
            bytes.extend_from_slice(&dispatch_data_bytes(&state, x[1]));
            let addr = make_dispatch_data(&mut state, core, bytes);
            ret(gate, addr);
        }
        f::DISPATCH_DATA_CREATE_MAP => {
            let mut state = cell.borrow_mut();
            let bytes = dispatch_data_bytes(&state, x[0]);
            let buffer = heap_buffer_for(&mut state, core, &bytes);
            if x[1] != 0 {
                core.write_u64(x[1], buffer);
            }
            if x[2] != 0 {
                core.write_u64(x[2], bytes.len() as u64);
            }
            ret(gate, x[0]);
        }
        f::DISPATCH_DATA_APPLY => {
            let (bytes, block) = {
                let state = cell.borrow();
                (dispatch_data_bytes(&state, x[0]), x[1])
            };
            if block != 0 {
                let mut state = cell.borrow_mut();
                let buffer = heap_buffer_for(&mut state, core, &bytes);
                let region = make_dispatch_data(&mut state, core, bytes.clone());
                drop(state);
                let copied = core.copy_block(block)?;
                core.call_guest_block(
                    copied,
                    &[region, 0, buffer, bytes.len() as u64],
                    &[],
                )?;
            }
            ret(gate, 1);
        }
        f::DISPATCH_DATA_CREATE_SUBRANGE => {
            let mut state = cell.borrow_mut();
            let bytes = dispatch_data_bytes(&state, x[0]);
            let offset = (x[1] as usize).min(bytes.len());
            let end = offset.saturating_add(x[2] as usize).min(bytes.len());
            let addr = make_dispatch_data(&mut state, core, bytes[offset..end].to_vec());
            ret(gate, addr);
        }
        f::DISPATCH_DATA_DESTRUCTOR_FREE | f::DISPATCH_DATA_DESTRUCTOR_MUNMAP => {
            let mut state = cell.borrow_mut();
            if x[0] != 0 {
                state.libsys.heap_free_block(x[0]);
            }
            ret(gate, 0);
        }
        f::DISPATCH_IO_CREATE => {
            let mut state = cell.borrow_mut();
            let addr = core.data_alloc(32, 8);
            state.libsys.io_objects.insert(
                addr,
                IoState { fd: x[1] as i32, path: None },
            );
            ret(gate, addr);
        }
        f::DISPATCH_IO_CREATE_WITH_PATH => {
            let path = read_cstr_lossy(core, x[1]);
            let mut state = cell.borrow_mut();
            match open_guest_path(&mut state, &path, x[2] as u32) {
                Ok(fd) => {
                    let addr = core.data_alloc(32, 8);
                    let host = state
                        .libsys
                        .resolve_path_checked(&path, true)
                        .ok()
                        .map(|(host, _)| host);
                    state.libsys.io_objects.insert(addr, IoState { fd, path: host });
                    ret(gate, addr);
                }
                Err(_) => ret(gate, 0),
            }
        }
        f::DISPATCH_IO_READ => {
            let (fd, handler) = {
                let state = cell.borrow();
                (
                    state.libsys.io_objects.get(&x[0]).map(|io| io.fd).unwrap_or(-1),
                    x[4],
                )
            };
            let offset = x[1] as i64;
            let length = x[2] as usize;
            let mut buf = vec![0u8; length];
            let mut state = cell.borrow_mut();
            let n = if offset >= 0 {
                match state.libsys.fds.get(&fd) {
                    Some(Fd::File(file)) => {
                        use std::os::unix::fs::FileExt;
                        file.read_at(&mut buf, offset as u64).map(|n| n as i64).unwrap_or(-1)
                    }
                    _ => state.libsys.fd_read(fd, &mut buf),
                }
            } else {
                state.libsys.fd_read(fd, &mut buf)
            };
            let data = if n > 0 {
                make_dispatch_data(&mut state, core, buf[..n as usize].to_vec())
            } else {
                make_dispatch_data(&mut state, core, Vec::new())
            };
            drop(state);
            run_block_arg(core, handler, &[1, data, 0])?;
            ret(gate, 0);
        }
        f::DISPATCH_IO_WRITE => {
            let (fd, handler) = {
                let state = cell.borrow();
                (
                    state.libsys.io_objects.get(&x[0]).map(|io| io.fd).unwrap_or(-1),
                    x[4],
                )
            };
            let offset = x[1] as i64;
            let mut state = cell.borrow_mut();
            let bytes = dispatch_data_bytes(&state, x[2]);
            let n = if offset >= 0 {
                match state.libsys.fds.get(&fd) {
                    Some(Fd::File(file)) => {
                        use std::os::unix::fs::FileExt;
                        file.write_at(&bytes, offset as u64).map(|n| n as i64).unwrap_or(-1)
                    }
                    _ => {
                        let HleState { libsys, log_lines, .. } = &mut *state;
                        libsys.fd_write(log_lines, fd, &bytes)
                    }
                }
            } else {
                let HleState { libsys, log_lines, .. } = &mut *state;
                libsys.fd_write(log_lines, fd, &bytes)
            };
            let empty = make_dispatch_data(&mut state, core, Vec::new());
            drop(state);
            run_block_arg(core, handler, &[1, empty, u64::from(n < 0) * 5])?;
            ret(gate, 0);
        }
        f::DISPATCH_IO_CLOSE => {
            let mut state = cell.borrow_mut();
            if let Some(io) = state.libsys.io_objects.remove(&x[0]) {
                state.libsys.fds.remove(&io.fd);
            }
            ret(gate, 0);
        }
        f::DISPATCH_IO_SET => ret(gate, 0),
        f::DISPATCH_READ => {
            let handler = x[3];
            let mut buf = vec![0u8; x[1] as usize];
            let mut state = cell.borrow_mut();
            let n = state.libsys.fd_read(x[0] as i32, &mut buf);
            let data = if n > 0 {
                make_dispatch_data(&mut state, core, buf[..n as usize].to_vec())
            } else {
                make_dispatch_data(&mut state, core, Vec::new())
            };
            drop(state);
            run_block_arg(core, handler, &[data, 0])?;
            ret(gate, 0);
        }
        f::DISPATCH_WRITE => {
            let handler = x[3];
            let mut state = cell.borrow_mut();
            let bytes = dispatch_data_bytes(&state, x[1]);
            let HleState { libsys, log_lines, .. } = &mut *state;
            libsys.fd_write(log_lines, x[0] as i32, &bytes);
            let empty = make_dispatch_data(&mut state, core, Vec::new());
            drop(state);
            run_block_arg(core, handler, &[empty, 0])?;
            ret(gate, 0);
        }
        f::DISPATCH_SOURCE_CREATE => {
            let mut state = cell.borrow_mut();
            let addr = core.data_alloc(32, 8);
            state.libsys.dispatch_sources.insert(
                addr,
                SourceState {
                    source_type: x[0],
                    handle: x[1],
                    mask: x[2],
                    queue: x[3],
                    event_handler: 0,
                    cancel_handler: 0,
                    registration_handler: 0,
                    timer: None,
                    resumed: false,
                    cancelled: false,
                    data: 0,
                },
            );
            ret(gate, addr);
        }
        f::DISPATCH_SOURCE_SET_EVENT_HANDLER => {
            let mut state = cell.borrow_mut();
            if let Some(source) = state.libsys.dispatch_sources.get_mut(&x[0]) {
                source.event_handler = x[1];
            }
            ret(gate, 0);
        }
        f::DISPATCH_SOURCE_SET_CANCEL_HANDLER => {
            let mut state = cell.borrow_mut();
            if let Some(source) = state.libsys.dispatch_sources.get_mut(&x[0]) {
                source.cancel_handler = x[1];
            }
            ret(gate, 0);
        }
        f::DISPATCH_SOURCE_SET_REGISTRATION_HANDLER => {
            let mut state = cell.borrow_mut();
            if let Some(source) = state.libsys.dispatch_sources.get_mut(&x[0]) {
                source.registration_handler = x[1];
            }
            ret(gate, 0);
        }
        f::DISPATCH_SOURCE_SET_TIMER => {
            let fire = {
                let mut state = cell.borrow_mut();
                match state.libsys.dispatch_sources.get_mut(&x[0]) {
                    Some(source) => {
                        source.timer = Some((x[1], x[2], x[3]));
                        if source.resumed && !source.cancelled && x[1] == 0 {
                            Some(source.event_handler)
                        } else {
                            None
                        }
                    }
                    None => None,
                }
            };
            if let Some(handler) = fire {
                run_block_arg(core, handler, &[])?;
            }
            ret(gate, 0);
        }
        f::DISPATCH_SOURCE_CANCEL => {
            let handler = {
                let mut state = cell.borrow_mut();
                match state.libsys.dispatch_sources.get_mut(&x[0]) {
                    Some(source) => {
                        source.cancelled = true;
                        source.cancel_handler
                    }
                    None => 0,
                }
            };
            run_block_arg(core, handler, &[])?;
            ret(gate, 0);
        }
        f::DISPATCH_SOURCE_GET_DATA => {
            let state = cell.borrow();
            ret(
                gate,
                state
                    .libsys
                    .dispatch_sources
                    .get(&x[0])
                    .map(|s| s.data)
                    .unwrap_or(0),
            );
        }
        f::DISPATCH_SOURCE_GET_HANDLE => {
            let state = cell.borrow();
            ret(
                gate,
                state
                    .libsys
                    .dispatch_sources
                    .get(&x[0])
                    .map(|s| s.handle)
                    .unwrap_or(0),
            );
        }
        f::DISPATCH_SOURCE_GET_MASK => {
            let state = cell.borrow();
            ret(
                gate,
                state
                    .libsys
                    .dispatch_sources
                    .get(&x[0])
                    .map(|s| s.mask)
                    .unwrap_or(0),
            );
        }
        f::DISPATCH_SOURCE_MERGE_DATA => {
            let handler = {
                let mut state = cell.borrow_mut();
                match state.libsys.dispatch_sources.get_mut(&x[0]) {
                    Some(source) => {
                        source.data = source.data.wrapping_add(x[1]);
                        if source.resumed && !source.cancelled {
                            source.event_handler
                        } else {
                            0
                        }
                    }
                    None => 0,
                }
            };
            run_block_arg(core, handler, &[])?;
            ret(gate, 0);
        }
        f::DISPATCH_SOURCE_TESTCANCEL => {
            let state = cell.borrow();
            ret(
                gate,
                u64::from(
                    state
                        .libsys
                        .dispatch_sources
                        .get(&x[0])
                        .map(|s| s.cancelled)
                        .unwrap_or(false),
                ),
            );
        }
        f::DISPATCH_RESUME => {
            let (registration, event) = {
                let mut state = cell.borrow_mut();
                match state.libsys.dispatch_sources.get_mut(&x[0]) {
                    Some(source) => {
                        let first = !source.resumed;
                        source.resumed = true;
                        let event = if !source.cancelled
                            && source.timer.map(|(start, _, _)| start == 0).unwrap_or(false)
                        {
                            source.event_handler
                        } else {
                            0
                        };
                        (if first { source.registration_handler } else { 0 }, event)
                    }
                    None => (0, 0),
                }
            };
            run_block_arg(core, registration, &[])?;
            run_block_arg(core, event, &[])?;
            ret(gate, 0);
        }
        f::DISPATCH_SUSPEND => ret(gate, 0),
        f::DISPATCH_SEMAPHORE_CREATE => {
            let mut state = cell.borrow_mut();
            let addr = core.data_alloc(32, 8);
            state.libsys.semaphores.insert(addr, x[0] as i64);
            ret(gate, addr);
        }
        f::DISPATCH_SEMAPHORE_SIGNAL => {
            let mut state = cell.borrow_mut();
            *state.libsys.semaphores.entry(x[0]).or_insert(0) += 1;
            ret(gate, 0);
        }
        f::DISPATCH_SEMAPHORE_WAIT => {
            let mut state = cell.borrow_mut();
            let count = state.libsys.semaphores.entry(x[0]).or_insert(0);
            if *count > 0 {
                *count -= 1;
                ret(gate, 0);
            } else if x[1] == u64::MAX {
                // DISPATCH_TIME_FOREVER on a single guest
                // thread can never be signaled; consume and
                // continue rather than deadlock the launch.
                *count -= 1;
                ret(gate, 0);
            } else {
                let wait_ns = x[1].min(100_000_000);
                drop(state);
                std::thread::sleep(std::time::Duration::from_nanos(wait_ns));
                ret(gate, 1);
            }
        }
        f::DISPATCH_GROUP_ASYNC => {
            {
                let mut state = cell.borrow_mut();
                state
                    .groups
                    .entry(x[0])
                    .or_insert(crate::hle_dispatch::GroupState {
                        count: 0,
                        pending_blocks: Vec::new(),
                    })
                    .count += 1;
            }
            run_block_arg(core, x[2], &[])?;
            let ready = {
                let mut state = cell.borrow_mut();
                match state.groups.get_mut(&x[0]) {
                    Some(group) => {
                        group.count -= 1;
                        if group.count <= 0 {
                            std::mem::take(&mut group.pending_blocks)
                        } else {
                            Vec::new()
                        }
                    }
                    None => Vec::new(),
                }
            };
            for block in ready {
                run_block_arg(core, block, &[])?;
            }
            ret(gate, 0);
        }
        f::DISPATCH_GROUP_WAIT => {
            let state = cell.borrow();
            let count = state.groups.get(&x[0]).map(|g| g.count).unwrap_or(0);
            ret(gate, u64::from(count > 0));
        }
        f::DISPATCH_QUEUE_GET_LABEL => {
            let state = cell.borrow();
            let label = if x[0] == core.main_queue_addr() {
                "com.apple.main-thread".to_string()
            } else {
                state
                    .libsys
                    .queue_labels
                    .get(&x[0])
                    .cloned()
                    .unwrap_or_else(|| "com.apple.root.default-qos".to_string())
            };
            drop(state);
            let addr = core.data_alloc(label.len() + 1, 1);
            write_cstr(core, addr, &label, label.len() + 1);
            ret(gate, addr);
        }
        f::DISPATCH_QUEUE_SET_SPECIFIC => {
            let mut state = cell.borrow_mut();
            state.libsys.queue_specifics.insert((x[0], x[1]), x[2]);
            ret(gate, 0);
        }
        f::DISPATCH_QUEUE_GET_SPECIFIC => {
            let state = cell.borrow();
            ret(
                gate,
                state
                    .libsys
                    .queue_specifics
                    .get(&(x[0], x[1]))
                    .copied()
                    .unwrap_or(0),
            );
        }
        f::DISPATCH_GET_SPECIFIC => {
            let state = cell.borrow();
            ret(
                gate,
                state
                    .libsys
                    .queue_specifics
                    .get(&(core.main_queue_addr(), x[0]))
                    .copied()
                    .unwrap_or(0),
            );
        }
        f::DISPATCH_SET_TARGET_QUEUE | f::DISPATCH_SET_FINALIZER => ret(gate, 0),
        f::DISPATCH_WALLTIME => {
            if x[0] == 0 {
                ret(gate, x[1]);
            } else {
                let bytes = guest_bytes(core, x[0], 16);
                let sec = i64::from_le_bytes(bytes[0..8].try_into().unwrap_or([0; 8]));
                let nsec = i64::from_le_bytes(bytes[8..16].try_into().unwrap_or([0; 8]));
                let base = (sec.max(0) as u64)
                    .saturating_mul(1_000_000_000)
                    .saturating_add(nsec.max(0) as u64);
                ret(gate, base.wrapping_add(x[1]));
            }
        }
        // --- CMTime ---
        f::CMTIME_MAKE => {
            let time = if x[1] as i32 == 0 {
                cmtime_invalid()
            } else {
                CmTime {
                    value: x[0] as i64,
                    timescale: x[1] as i32,
                    flags: CMTIME_VALID,
                    epoch: 0,
                }
            };
            write_cmtime(core, x[8], time);
            ret(gate, 0);
        }
        f::CMTIME_MAKE_WITH_SECONDS => {
            let seconds = arg_f64(gate, 0);
            let time = if seconds.is_nan() {
                cmtime_invalid()
            } else if seconds == f64::INFINITY {
                CmTime { value: 0, timescale: 0, flags: CMTIME_POS_INF, epoch: 0 }
            } else if seconds == f64::NEG_INFINITY {
                CmTime { value: 0, timescale: 0, flags: CMTIME_NEG_INF, epoch: 0 }
            } else {
                let timescale = if (x[0] as i32) > 0 { x[0] as i32 } else { 600 };
                CmTime {
                    value: (seconds * timescale as f64).round() as i64,
                    timescale,
                    flags: CMTIME_VALID,
                    epoch: 0,
                }
            };
            write_cmtime(core, x[8], time);
            ret(gate, 0);
        }
        f::CMTIME_GET_SECONDS => {
            ret_f64(gate, cmtime_seconds(read_cmtime(core, x[0])));
        }
        f::CMTIME_ADD => {
            let result = cmtime_add(read_cmtime(core, x[0]), read_cmtime(core, x[1]), false);
            write_cmtime(core, x[8], result);
            ret(gate, 0);
        }
        f::CMTIME_SUBTRACT => {
            let result = cmtime_add(read_cmtime(core, x[0]), read_cmtime(core, x[1]), true);
            write_cmtime(core, x[8], result);
            ret(gate, 0);
        }
        f::CMTIME_COMPARE => {
            ret_i64(gate, cmtime_compare(read_cmtime(core, x[0]), read_cmtime(core, x[1])));
        }
        f::CMTIME_CONVERT_SCALE => {
            let time = read_cmtime(core, x[0]);
            let new_scale = x[1] as i32;
            let method = x[2] as i32;
            let result = if time.flags != CMTIME_VALID || new_scale <= 0 {
                cmtime_invalid()
            } else if time.timescale == 0 {
                CmTime { value: 0, timescale: new_scale, flags: CMTIME_VALID, epoch: time.epoch }
            } else {
                let scaled = time.value as f64 * new_scale as f64 / time.timescale as f64;
                let rounded = match method {
                    1 => scaled.trunc(),
                    2 => scaled.abs().ceil() * scaled.signum(),
                    4 => scaled.ceil(),
                    5 => scaled.floor(),
                    _ => scaled.round(),
                };
                CmTime {
                    value: rounded as i64,
                    timescale: new_scale,
                    flags: CMTIME_VALID,
                    epoch: time.epoch,
                }
            };
            write_cmtime(core, x[8], result);
            ret(gate, 0);
        }
        f::CMTIME_MAKE_FROM_DICTIONARY => {
            write_cmtime(core, x[8], cmtime_invalid());
            ret(gate, 0);
        }
        f::CMTIME_RANGE_CONTAINS_TIME => {
            let (start, duration) = read_cmtime_range(core, x[0]);
            let time = read_cmtime(core, x[1]);
            let contains = if duration.flags == CMTIME_INDEFINITE {
                cmtime_compare(time, start) >= 0
            } else {
                let end = cmtime_add(start, duration, false);
                cmtime_compare(time, start) >= 0 && cmtime_compare(time, end) < 0
            };
            ret(gate, u64::from(contains));
        }
        f::CMTIME_RANGE_CONTAINS_RANGE => {
            let (start1, dur1) = read_cmtime_range(core, x[0]);
            let (start2, dur2) = read_cmtime_range(core, x[1]);
            let end1 = cmtime_add(start1, dur1, false);
            let end2 = cmtime_add(start2, dur2, false);
            let contains = cmtime_compare(start2, start1) >= 0
                && cmtime_compare(end2, end1) <= 0;
            ret(gate, u64::from(contains));
        }
        f::CMTIME_RANGE_EQUAL => {
            let (start1, dur1) = read_cmtime_range(core, x[0]);
            let (start2, dur2) = read_cmtime_range(core, x[1]);
            let equal = cmtime_compare(start1, start2) == 0
                && cmtime_compare(dur1, dur2) == 0;
            ret(gate, u64::from(equal));
        }
        f::CMTIME_RANGE_FROM_TIME_TO_TIME => {
            let start = read_cmtime(core, x[0]);
            let end = read_cmtime(core, x[1]);
            let duration = cmtime_add(end, start, true);
            write_cmtime_range(core, x[8], start, duration);
            ret(gate, 0);
        }
        f::CMTIME_RANGE_GET_END => {
            let (start, duration) = read_cmtime_range(core, x[0]);
            write_cmtime(core, x[8], cmtime_add(start, duration, false));
            ret(gate, 0);
        }
        f::CMTIME_RANGE_GET_INTERSECTION => {
            let (start1, dur1) = read_cmtime_range(core, x[0]);
            let (start2, dur2) = read_cmtime_range(core, x[1]);
            let end1 = cmtime_add(start1, dur1, false);
            let end2 = cmtime_add(start2, dur2, false);
            let start = if cmtime_compare(start1, start2) >= 0 { start1 } else { start2 };
            let end = if cmtime_compare(end1, end2) <= 0 { end1 } else { end2 };
            if cmtime_compare(end, start) <= 0 {
                write_cmtime_range(core, x[8], cmtime_invalid(), cmtime_invalid());
            } else {
                let duration = cmtime_add(end, start, true);
                write_cmtime_range(core, x[8], start, duration);
            }
            ret(gate, 0);
        }
        f::CMTIME_RANGE_GET_UNION => {
            let (start1, dur1) = read_cmtime_range(core, x[0]);
            let (start2, dur2) = read_cmtime_range(core, x[1]);
            let end1 = cmtime_add(start1, dur1, false);
            let end2 = cmtime_add(start2, dur2, false);
            let start = if cmtime_compare(start1, start2) <= 0 { start1 } else { start2 };
            let end = if cmtime_compare(end1, end2) >= 0 { end1 } else { end2 };
            let duration = cmtime_add(end, start, true);
            write_cmtime_range(core, x[8], start, duration);
            ret(gate, 0);
        }
        // --- sincos / matrix invert ---
        f::SINCOS_STRET => {
            let value = arg_f64(gate, 0);
            let mut b = [0u8; 16];
            b[0..8].copy_from_slice(&value.sin().to_le_bytes());
            b[8..16].copy_from_slice(&value.cos().to_le_bytes());
            put_bytes(core, x[8], &b);
            ret(gate, 0);
        }
        f::SINCOSF_STRET => {
            let value = arg_f32(gate, 0);
            let mut b = [0u8; 8];
            b[0..4].copy_from_slice(&value.sin().to_le_bytes());
            b[4..8].copy_from_slice(&value.cos().to_le_bytes());
            put_bytes(core, x[8], &b);
            ret(gate, 0);
        }
        f::INVERT_D2 => {
            let a = arg_f64(gate, 0);
            let c = f64::from_bits((gate.v[0] >> 64) as u64);
            let b = arg_f64(gate, 1);
            let d = f64::from_bits((gate.v[1] >> 64) as u64);
            let det = a * d - b * c;
            if det == 0.0 {
                gate.v[0] = 0;
                gate.v[1] = 0;
            } else {
                gate.v[0] = (d / det).to_bits() as u128 | (((-c / det).to_bits() as u128) << 64);
                gate.v[1] = ((-b / det).to_bits() as u128) | (((a / det).to_bits() as u128) << 64);
            }
            ret(gate, 0);
        }
        f::INVERT_D3 => {
            let cols: [[f64; 3]; 3] = [
                [
                    arg_f64(gate, 0),
                    f64::from_bits((gate.v[0] >> 64) as u64),
                    arg_f64(gate, 1),
                ],
                [
                    arg_f64(gate, 2),
                    f64::from_bits((gate.v[2] >> 64) as u64),
                    arg_f64(gate, 3),
                ],
                [
                    arg_f64(gate, 4),
                    f64::from_bits((gate.v[4] >> 64) as u64),
                    arg_f64(gate, 5),
                ],
            ];
            let m = [
                [cols[0][0], cols[1][0], cols[2][0]],
                [cols[0][1], cols[1][1], cols[2][1]],
                [cols[0][2], cols[1][2], cols[2][2]],
            ];
            match invert3(m) {
                Some(inv) => {
                    for col in 0..3 {
                        gate.v[col * 2] = inv[0][col].to_bits() as u128
                            | ((inv[1][col].to_bits() as u128) << 64);
                        gate.v[col * 2 + 1] = inv[2][col].to_bits() as u128;
                    }
                }
                None => {
                    for v in gate.v.iter_mut().take(6) {
                        *v = 0;
                    }
                }
            }
            ret(gate, 0);
        }
        f::INVERT_D4 => {
            let mut m = [[0f64; 4]; 4];
            for col in 0..4 {
                for row in 0..4 {
                    let v = gate.v[col * 2 + row / 2];
                    m[row][col] = f64::from_bits(if row % 2 == 0 {
                        v as u64
                    } else {
                        (v >> 64) as u64
                    });
                }
            }
            match invert4(m) {
                Some(inv) => {
                    for col in 0..4 {
                        for pair in 0..2 {
                            let lo = inv[pair * 2][col].to_bits() as u128;
                            let hi = inv[pair * 2 + 1][col].to_bits() as u128;
                            gate.v[col * 2 + pair] = lo | (hi << 64);
                        }
                    }
                }
                None => {
                    for v in gate.v.iter_mut() {
                        *v = 0;
                    }
                }
            }
            ret(gate, 0);
        }
        f::INVERT_F2 => {
            let a = arg_f32(gate, 0) as f64;
            let c = f32::from_bits((gate.v[0] >> 32) as u32) as f64;
            let b = arg_f32(gate, 1) as f64;
            let d = f32::from_bits((gate.v[1] >> 32) as u32) as f64;
            let det = a * d - b * c;
            if det == 0.0 {
                gate.v[0] = 0;
                gate.v[1] = 0;
            } else {
                gate.v[0] = ((d / det) as f32).to_bits() as u128
                    | (((( -c / det) as f32).to_bits() as u128) << 32);
                gate.v[1] = (((-b / det) as f32).to_bits() as u128)
                    | ((((a / det) as f32).to_bits() as u128) << 32);
            }
            ret(gate, 0);
        }
        f::INVERT_F3 => {
            let mut m = [[0f64; 3]; 3];
            for col in 0..3 {
                for row in 0..3 {
                    m[row][col] =
                        f32::from_bits((gate.v[col] >> (row * 32)) as u32) as f64;
                }
            }
            match invert3(m) {
                Some(inv) => {
                    for col in 0..3 {
                        let mut packed = 0u128;
                        for row in 0..3 {
                            packed |= ((inv[row][col] as f32).to_bits() as u128) << (row * 32);
                        }
                        gate.v[col] = packed;
                    }
                }
                None => {
                    for v in gate.v.iter_mut().take(3) {
                        *v = 0;
                    }
                }
            }
            ret(gate, 0);
        }
        f::INVERT_F4 => {
            let mut m = [[0f64; 4]; 4];
            for col in 0..4 {
                for row in 0..4 {
                    m[row][col] =
                        f32::from_bits((gate.v[col] >> (row * 32)) as u32) as f64;
                }
            }
            match invert4(m) {
                Some(inv) => {
                    for col in 0..4 {
                        let mut packed = 0u128;
                        for row in 0..4 {
                            packed |= ((inv[row][col] as f32).to_bits() as u128) << (row * 32);
                        }
                        gate.v[col] = packed;
                    }
                }
                None => {
                    for v in gate.v.iter_mut().take(4) {
                        *v = 0;
                    }
                }
            }
            ret(gate, 0);
        }
        // --- misc ---
        f::CHKSTK => {
            // ___chkstk_darwin probes the stack pages below SP
            // for an alloca of the size in x8/x9 and preserves
            // every register (callers keep the alloca size in
            // x8 across the call), so leave gate.x untouched.
            let size = x[8].min(1024 * 1024);
            let mut probe = gate.sp;
            let bottom = gate.sp.saturating_sub(size);
            while probe > bottom {
                probe = probe.saturating_sub(4096);
                let _ = core.read_bytes(probe, 1);
            }
        }
        f::GETADDRINFO => {
            use crate::guest_sockets as gs;
            let node = if x[0] != 0 {
                Some(read_cstr_lossy(core, x[0]))
            } else {
                None
            };
            let service = if x[1] != 0 {
                Some(read_cstr_lossy(core, x[1]))
            } else {
                None
            };
            let (mut hflags, mut hfamily, mut hsocktype, mut hprotocol) = (0i32, 0i32, 0i32, 0i32);
            if x[2] != 0 {
                if let Ok(b) = core.read_bytes(x[2], 16) {
                    hflags = i32::from_le_bytes(b[0..4].try_into().unwrap());
                    hfamily = i32::from_le_bytes(b[4..8].try_into().unwrap());
                    hsocktype = i32::from_le_bytes(b[8..12].try_into().unwrap());
                    hprotocol = i32::from_le_bytes(b[12..16].try_into().unwrap());
                }
            }
            let resolved = gs::resolve(
                node.as_deref(),
                service.as_deref(),
                hfamily,
                hsocktype,
                hprotocol,
                hflags,
            );
            match resolved {
                Err(eai) => {
                    if x[3] != 0 {
                        core.write_u64(x[3], 0);
                    }
                    ret(gate, eai as u64);
                }
                Ok(list) => {
                    let mut state = cell.borrow_mut();
                    let mut allocs: Vec<u64> = Vec::new();
                    let mut head = 0u64;
                    let mut prev = 0u64;
                    for item in &list {
                        let node_addr = state.libsys.heap_alloc(core, 48, 8);
                        let sa = gs::GuestAddr::Inet(item.addr);
                        let sa_bytes = gs::format_sockaddr(&sa);
                        let sa_addr = state.libsys.heap_alloc(core, sa_bytes.len() as u64, 8);
                        put_bytes(core, sa_addr, &sa_bytes);
                        let canon = if hflags & gs::AI_CANONNAME != 0 {
                            let name = node.clone().unwrap_or_default();
                            let addr = state.libsys.heap_alloc(core, name.len() as u64 + 1, 8);
                            let mut bytes = name.into_bytes();
                            bytes.push(0);
                            put_bytes(core, addr, &bytes);
                            allocs.push(addr);
                            addr
                        } else {
                            0
                        };
                        let mut b = [0u8; 48];
                        b[0..4].copy_from_slice(&hflags.to_le_bytes());
                        b[4..8].copy_from_slice(&sa.family().to_le_bytes());
                        b[8..12].copy_from_slice(&item.socktype.to_le_bytes());
                        b[12..16].copy_from_slice(&item.protocol.to_le_bytes());
                        b[16..20].copy_from_slice(&(sa_bytes.len() as u32).to_le_bytes());
                        b[24..32].copy_from_slice(&canon.to_le_bytes());
                        b[32..40].copy_from_slice(&sa_addr.to_le_bytes());
                        put_bytes(core, node_addr, &b);
                        allocs.push(node_addr);
                        allocs.push(sa_addr);
                        if head == 0 {
                            head = node_addr;
                        } else {
                            core.write_u64(prev + 40, node_addr);
                        }
                        prev = node_addr;
                    }
                    state.libsys.addrinfo_allocs.insert(head, allocs);
                    if x[3] != 0 {
                        core.write_u64(x[3], head);
                    }
                    ret(gate, 0);
                }
            }
        }
        f::FREEADDRINFO => {
            let mut state = cell.borrow_mut();
            if let Some(allocs) = state.libsys.addrinfo_allocs.remove(&x[0]) {
                for addr in allocs {
                    state.libsys.heap_free_block(addr);
                }
            }
            ret(gate, 0);
        }
        f::GETNAMEINFO => {
            use crate::guest_sockets as gs;
            // (sa, salen, host, hostlen, serv, servlen, flags)
            let parsed = read_sockaddr(core, x[0], x[1]);
            match parsed {
                Err(_) => ret(gate, gs::EAI_NONAME as u64),
                Ok(addr) => {
                    let flags = x[6] as i32;
                    let mut code = 0u64;
                    if x[2] != 0 && x[3] > 0 {
                        // NI_NAMEREQD (4): no reverse names in
                        // this runtime; fail honestly.
                        if flags & 0x4 != 0 {
                            code = gs::EAI_NONAME as u64;
                        } else {
                            let host = match &addr {
                                gs::GuestAddr::Inet(sa) => sa.ip().to_string(),
                                gs::GuestAddr::Unix(p) => p.clone(),
                                gs::GuestAddr::Unspec => String::new(),
                            };
                            let cap = (x[3] as usize).saturating_sub(1).min(host.len());
                            let mut bytes = host.as_bytes()[..cap].to_vec();
                            bytes.push(0);
                            put_bytes(core, x[2], &bytes);
                        }
                    }
                    if code == 0 && x[4] != 0 && x[5] > 0 {
                        let serv = match &addr {
                            gs::GuestAddr::Inet(sa) => {
                                let port = sa.port();
                                if flags & 0x8 != 0 {
                                    port.to_string()
                                } else {
                                    match port {
                                        80 => "http".to_string(),
                                        443 => "https".to_string(),
                                        53 => "domain".to_string(),
                                        22 => "ssh".to_string(),
                                        _ => port.to_string(),
                                    }
                                }
                            }
                            _ => String::new(),
                        };
                        let cap = (x[5] as usize).saturating_sub(1).min(serv.len());
                        let mut bytes = serv.as_bytes()[..cap].to_vec();
                        bytes.push(0);
                        put_bytes(core, x[4], &bytes);
                    }
                    ret(gate, code);
                }
            }
        }
        f::GAI_STRERROR => {
            use crate::guest_sockets as gs;
            let text = match x[0] as i32 {
                gs::EAI_AGAIN => "Temporary failure in name resolution",
                gs::EAI_BADFLAGS => "Bad value for ai_flags",
                gs::EAI_FAIL => "Non-recoverable failure in name resolution",
                gs::EAI_FAMILY => "ai_family not supported",
                gs::EAI_NONAME => "Name or service not known",
                gs::EAI_SERVICE => "Servname not supported for ai_socktype",
                _ => "Unknown error",
            };
            let mut state = cell.borrow_mut();
            let addr = state.libsys.heap_alloc(core, text.len() as u64 + 1, 8);
            let mut bytes = text.as_bytes().to_vec();
            bytes.push(0);
            put_bytes(core, addr, &bytes);
            ret(gate, addr);
        }
        // --- sockets (network-egress slice) ---
        f::SOCKET => {
            let mut state = cell.borrow_mut();
            match crate::guest_sockets::GuestSocket::new(x[0] as i32, x[1] as i32, x[2] as i32)
            {
                Ok(sock) => {
                    let fd = state.libsys.alloc_fd(Fd::Socket(Rc::new(std::cell::RefCell::new(sock))));
                    ret_i64(gate, fd as i64);
                }
                Err(e) => fail(core, &mut state, gate, e),
            }
        }
        f::SOCKETPAIR => {
            let mut state = cell.borrow_mut();
            if x[0] as i32 != crate::guest_sockets::AF_UNIX {
                fail(core, &mut state, gate, crate::guest_sockets::EAFNOSUPPORT);
            } else {
                match crate::guest_sockets::GuestSocket::pair() {
                    Ok((a, b)) => {
                        let fa = state.libsys.alloc_fd(Fd::Socket(Rc::new(std::cell::RefCell::new(a))));
                        let fb = state.libsys.alloc_fd(Fd::Socket(Rc::new(std::cell::RefCell::new(b))));
                        if x[3] != 0 {
                            let mut b8 = [0u8; 8];
                            b8[0..4].copy_from_slice(&fa.to_le_bytes());
                            b8[4..8].copy_from_slice(&fb.to_le_bytes());
                            put_bytes(core, x[3], &b8);
                        }
                        ret(gate, 0);
                    }
                    Err(e) => fail(core, &mut state, gate, e),
                }
            }
        }
        f::BIND => {
            let mut state = cell.borrow_mut();
            let parsed = read_sockaddr(core, x[1], x[2]);
            match (sock_of(&state, x[0] as i32), parsed) {
                (Ok(sock), Ok(addr)) => {
                    let host = match &addr {
                        crate::guest_sockets::GuestAddr::Unix(p) => {
                            Some(unix_host_path(&mut state, p))
                        }
                        _ => None,
                    };
                    match sock.borrow_mut().bind(&addr, host) {
                        Ok(()) => ret(gate, 0),
                        Err(e) => fail(core, &mut state, gate, e),
                    }
                }
                (Err(e), _) => fail(core, &mut state, gate, e),
                (_, Err(e)) => fail(core, &mut state, gate, e),
            }
        }
        f::LISTEN => {
            let mut state = cell.borrow_mut();
            match sock_of(&state, x[0] as i32) {
                Ok(sock) => match sock.borrow_mut().listen(x[1] as i32) {
                    Ok(()) => ret(gate, 0),
                    Err(e) => fail(core, &mut state, gate, e),
                },
                Err(e) => fail(core, &mut state, gate, e),
            }
        }
        f::ACCEPT => {
            let mut state = cell.borrow_mut();
            match sock_of(&state, x[0] as i32) {
                Ok(sock) => match sock.borrow_mut().accept() {
                    Ok(mut accepted) => {
                        let peer = accepted.peer_addr().unwrap_or(crate::guest_sockets::GuestAddr::Unspec);
                        let fd = state
                            .libsys
                            .alloc_fd(Fd::Socket(Rc::new(std::cell::RefCell::new(accepted))));
                        write_sockaddr(core, x[1], x[2], &peer);
                        ret_i64(gate, fd as i64);
                    }
                    Err(e) => fail(core, &mut state, gate, e),
                },
                Err(e) => fail(core, &mut state, gate, e),
            }
        }
        f::CONNECT => {
            let mut state = cell.borrow_mut();
            let parsed = read_sockaddr(core, x[1], x[2]);
            match (sock_of(&state, x[0] as i32), parsed) {
                (Ok(sock), Ok(addr)) => {
                    let host = match &addr {
                        crate::guest_sockets::GuestAddr::Unix(p) => {
                            Some(unix_host_path(&mut state, p))
                        }
                        _ => None,
                    };
                    match sock.borrow_mut().connect(&addr, host) {
                        Ok(()) => ret(gate, 0),
                        Err(e) => fail(core, &mut state, gate, e),
                    }
                }
                (Err(e), _) => fail(core, &mut state, gate, e),
                (_, Err(e)) => fail(core, &mut state, gate, e),
            }
        }
        f::CONNECTX => {
            // (fd, sa_endpoints*, associd, flags, iov, iovlen,
            // bytes_sent*)
            let mut state = cell.borrow_mut();
            let endpoints = core.read_bytes(x[1], 40).unwrap_or_default();
            let get_ptr = |off: usize| -> u64 {
                if endpoints.len() >= off + 8 {
                    u64::from_le_bytes(endpoints[off..off + 8].try_into().unwrap())
                } else {
                    0
                }
            };
            let get_len = |off: usize| -> u64 {
                if endpoints.len() >= off + 4 {
                    u32::from_le_bytes(endpoints[off..off + 4].try_into().unwrap()) as u64
                } else {
                    0
                }
            };
            let src = if get_ptr(8) != 0 {
                read_sockaddr(core, get_ptr(8), get_len(16)).ok()
            } else {
                None
            };
            let dst = read_sockaddr(core, get_ptr(24), get_len(32));
            match (sock_of(&state, x[0] as i32), dst) {
                (Ok(sock), Ok(dst)) => {
                    let src_host = match &src {
                        Some(crate::guest_sockets::GuestAddr::Unix(p)) => {
                            Some(unix_host_path(&mut state, p))
                        }
                        _ => None,
                    };
                    let dst_host = match &dst {
                        crate::guest_sockets::GuestAddr::Unix(p) => {
                            Some(unix_host_path(&mut state, p))
                        }
                        _ => None,
                    };
                    match sock.borrow_mut().connectx(src.as_ref(), &dst, src_host, dst_host) {
                        Ok(()) => {
                            // CONNECT_DATA: send the iov payload.
                            let mut sent = 0u64;
                            if x[4] != 0 && x[5] > 0 {
                                let mut payload = Vec::new();
                                for i in 0..(x[5] as usize).min(64) {
                                    if let Ok(b) = core.read_bytes(x[4] + (i as u64) * 16, 16) {
                                        let base = u64::from_le_bytes(b[0..8].try_into().unwrap());
                                        let len = u64::from_le_bytes(b[8..16].try_into().unwrap()) as usize;
                                        payload.extend(guest_bytes(core, base, len.min(65536)));
                                    }
                                }
                                if let Ok(n) = sock.borrow_mut().send(&payload, 0) {
                                    sent = n as u64;
                                }
                            }
                            if x[6] != 0 {
                                core.write_u64(x[6], sent);
                            }
                            ret(gate, 0);
                        }
                        Err(e) => fail(core, &mut state, gate, e),
                    }
                }
                (Err(e), _) => fail(core, &mut state, gate, e),
                (_, Err(e)) => fail(core, &mut state, gate, e),
            }
        }
        f::DISCONNECTX => {
            let mut state = cell.borrow_mut();
            match sock_of(&state, x[0] as i32) {
                Ok(sock) => match sock.borrow_mut().disconnectx() {
                    Ok(()) => ret(gate, 0),
                    Err(e) => fail(core, &mut state, gate, e),
                },
                Err(e) => fail(core, &mut state, gate, e),
            }
        }
        f::SEND => {
            let bytes = guest_bytes(core, x[1], (x[2] as usize).min(1 << 20));
            let mut state = cell.borrow_mut();
            match sock_of(&state, x[0] as i32) {
                Ok(sock) => match sock.borrow_mut().send(&bytes, x[3] as i32) {
                    Ok(n) => ret_i64(gate, n as i64),
                    Err(e) => fail(core, &mut state, gate, e),
                },
                Err(e) => fail(core, &mut state, gate, e),
            }
        }
        f::RECV => {
            let mut state = cell.borrow_mut();
            match sock_of(&state, x[0] as i32) {
                Ok(sock) => {
                    let mut buf = vec![0u8; (x[2] as usize).min(1 << 20)];
                    match sock.borrow_mut().recv(&mut buf, x[3] as i32) {
                        Ok((n, _)) => {
                            if n > 0 {
                                put_bytes(core, x[1], &buf[..n]);
                            }
                            ret_i64(gate, n as i64);
                        }
                        Err(e) => fail(core, &mut state, gate, e),
                    }
                }
                Err(e) => fail(core, &mut state, gate, e),
            }
        }
        f::SENDTO => {
            let bytes = guest_bytes(core, x[1], (x[2] as usize).min(1 << 20));
            let mut state = cell.borrow_mut();
            let dest = if x[4] != 0 {
                match read_sockaddr(core, x[4], x[5]) {
                    Ok(a) => Some(a),
                    Err(e) => {
                        fail(core, &mut state, gate, e);
                        return Ok(());
                    }
                }
            } else {
                None
            };
            match sock_of(&state, x[0] as i32) {
                Ok(sock) => {
                    let host = match &dest {
                        Some(crate::guest_sockets::GuestAddr::Unix(p)) => {
                            Some(unix_host_path(&mut state, p))
                        }
                        _ => None,
                    };
                    match sock.borrow_mut().send_to(&bytes, x[3] as i32, dest.as_ref(), host) {
                        Ok(n) => ret_i64(gate, n as i64),
                        Err(e) => fail(core, &mut state, gate, e),
                    }
                }
                Err(e) => fail(core, &mut state, gate, e),
            }
        }
        f::RECVFROM => {
            let mut state = cell.borrow_mut();
            match sock_of(&state, x[0] as i32) {
                Ok(sock) => {
                    let mut buf = vec![0u8; (x[2] as usize).min(1 << 20)];
                    match sock.borrow_mut().recv(&mut buf, x[3] as i32) {
                        Ok((n, from)) => {
                            if n > 0 {
                                put_bytes(core, x[1], &buf[..n]);
                            }
                            if let Some(from) = from {
                                write_sockaddr(core, x[4], x[5], &from);
                            }
                            ret_i64(gate, n as i64);
                        }
                        Err(e) => fail(core, &mut state, gate, e),
                    }
                }
                Err(e) => fail(core, &mut state, gate, e),
            }
        }
        f::SENDMSG => {
            let mut state = cell.borrow_mut();
            let msg = core.read_bytes(x[1], 48).unwrap_or_default();
            let get_ptr = |b: &[u8], off: usize| -> u64 {
                if b.len() >= off + 8 {
                    u64::from_le_bytes(b[off..off + 8].try_into().unwrap())
                } else {
                    0
                }
            };
            let name_ptr = get_ptr(&msg, 0);
            let name_len = if msg.len() >= 12 {
                u32::from_le_bytes(msg[8..12].try_into().unwrap()) as u64
            } else {
                0
            };
            let iov_ptr = get_ptr(&msg, 16);
            let iov_len = if msg.len() >= 28 {
                i32::from_le_bytes(msg[24..28].try_into().unwrap())
            } else {
                0
            };
            let dest = if name_ptr != 0 {
                match read_sockaddr(core, name_ptr, name_len) {
                    Ok(a) => Some(a),
                    Err(e) => {
                        fail(core, &mut state, gate, e);
                        return Ok(());
                    }
                }
            } else {
                None
            };
            let mut payload = Vec::new();
            for i in 0..(iov_len.max(0) as usize).min(256) {
                if let Ok(b) = core.read_bytes(iov_ptr + (i as u64) * 16, 16) {
                    let base = u64::from_le_bytes(b[0..8].try_into().unwrap());
                    let len = u64::from_le_bytes(b[8..16].try_into().unwrap()) as usize;
                    payload.extend(guest_bytes(core, base, len.min(1 << 20)));
                    if payload.len() > (4 << 20) {
                        break;
                    }
                }
            }
            match sock_of(&state, x[0] as i32) {
                Ok(sock) => {
                    let host = match &dest {
                        Some(crate::guest_sockets::GuestAddr::Unix(p)) => {
                            Some(unix_host_path(&mut state, p))
                        }
                        _ => None,
                    };
                    match sock.borrow_mut().send_to(&payload, x[2] as i32, dest.as_ref(), host) {
                        Ok(n) => ret_i64(gate, n as i64),
                        Err(e) => fail(core, &mut state, gate, e),
                    }
                }
                Err(e) => fail(core, &mut state, gate, e),
            }
        }
        f::RECVMSG => {
            let mut state = cell.borrow_mut();
            let msg = core.read_bytes(x[1], 48).unwrap_or_default();
            let get_ptr = |b: &[u8], off: usize| -> u64 {
                if b.len() >= off + 8 {
                    u64::from_le_bytes(b[off..off + 8].try_into().unwrap())
                } else {
                    0
                }
            };
            let name_ptr = get_ptr(&msg, 0);
            let iov_ptr = get_ptr(&msg, 16);
            let iov_len = if msg.len() >= 28 {
                i32::from_le_bytes(msg[24..28].try_into().unwrap())
            } else {
                0
            };
            let mut iovs: Vec<(u64, usize)> = Vec::new();
            let mut capacity = 0usize;
            for i in 0..(iov_len.max(0) as usize).min(256) {
                if let Ok(b) = core.read_bytes(iov_ptr + (i as u64) * 16, 16) {
                    let base = u64::from_le_bytes(b[0..8].try_into().unwrap());
                    let len = u64::from_le_bytes(b[8..16].try_into().unwrap()) as usize;
                    capacity += len.min(1 << 20);
                    iovs.push((base, len.min(1 << 20)));
                }
            }
            match sock_of(&state, x[0] as i32) {
                Ok(sock) => {
                    let mut buf = vec![0u8; capacity];
                    match sock.borrow_mut().recv(&mut buf, x[2] as i32) {
                        Ok((n, from)) => {
                            let mut off = 0usize;
                            for (base, len) in &iovs {
                                if off >= n {
                                    break;
                                }
                                let take = (*len).min(n - off);
                                put_bytes(core, *base, &buf[off..off + take]);
                                off += take;
                            }
                            if name_ptr != 0 {
                                if let Some(from) = from {
                                    let bytes = crate::guest_sockets::format_sockaddr(&from);
                                    let cap = if msg.len() >= 12 {
                                        u32::from_le_bytes(msg[8..12].try_into().unwrap()) as usize
                                    } else {
                                        0
                                    };
                                    let w = cap.min(bytes.len());
                                    if w > 0 {
                                        let _ = core.write_bytes(name_ptr, &bytes[..w]);
                                    }
                                    let _ = core.write_bytes(
                                        x[1] + 8,
                                        &(bytes.len() as u32).to_le_bytes(),
                                    );
                                }
                            }
                            // msg_controllen = 0, msg_flags = 0:
                            // no ancillary data in this runtime.
                            let _ = core.write_bytes(x[1] + 40, &0u32.to_le_bytes());
                            let _ = core.write_bytes(x[1] + 44, &0i32.to_le_bytes());
                            ret_i64(gate, n as i64);
                        }
                        Err(e) => fail(core, &mut state, gate, e),
                    }
                }
                Err(e) => fail(core, &mut state, gate, e),
            }
        }
        f::SHUTDOWN => {
            let mut state = cell.borrow_mut();
            match sock_of(&state, x[0] as i32) {
                Ok(sock) => match sock.borrow_mut().shutdown(x[1] as i32) {
                    Ok(()) => ret(gate, 0),
                    Err(e) => fail(core, &mut state, gate, e),
                },
                Err(e) => fail(core, &mut state, gate, e),
            }
        }
        f::GETSOCKNAME => {
            let mut state = cell.borrow_mut();
            match sock_of(&state, x[0] as i32) {
                Ok(sock) => {
                    let local = sock.borrow_mut().local_addr();
                    write_sockaddr(core, x[1], x[2], &local);
                    ret(gate, 0);
                }
                Err(e) => fail(core, &mut state, gate, e),
            }
        }
        f::GETPEERNAME => {
            let mut state = cell.borrow_mut();
            match sock_of(&state, x[0] as i32) {
                Ok(sock) => match sock.borrow_mut().peer_addr() {
                    Ok(peer) => {
                        write_sockaddr(core, x[1], x[2], &peer);
                        ret(gate, 0);
                    }
                    Err(e) => fail(core, &mut state, gate, e),
                },
                Err(e) => fail(core, &mut state, gate, e),
            }
        }
        f::SETSOCKOPT => {
            let mut state = cell.borrow_mut();
            match sock_of(&state, x[0] as i32) {
                Ok(sock) => {
                    let value = core
                        .read_bytes(x[3], 4)
                        .ok()
                        .map_or(0, |b| i32::from_le_bytes([b[0], b[1], b[2], b[3]]));
                    match sock.borrow_mut().set_option(x[1] as i32, x[2] as i32, value) {
                        Ok(()) => ret(gate, 0),
                        Err(e) => fail(core, &mut state, gate, e),
                    }
                }
                Err(e) => fail(core, &mut state, gate, e),
            }
        }
        f::GETSOCKOPT => {
            let mut state = cell.borrow_mut();
            match sock_of(&state, x[0] as i32) {
                Ok(sock) => match sock.borrow_mut().get_option(x[1] as i32, x[2] as i32) {
                    Ok(value) => {
                        if x[3] != 0 {
                            let _ = core.write_bytes(x[3], &value.to_le_bytes());
                        }
                        if x[4] != 0 {
                            let _ = core.write_bytes(x[4], &4u32.to_le_bytes());
                        }
                        ret(gate, 0);
                    }
                    Err(e) => fail(core, &mut state, gate, e),
                },
                Err(e) => fail(core, &mut state, gate, e),
            }
        }
        f::KQUEUE => {
            let mut state = cell.borrow_mut();
            let fd = state.libsys.alloc_fd(Fd::Kqueue(Rc::new(std::cell::RefCell::new(
                darwin_kernel::events::Kqueue::new(),
            ))));
            ret_i64(gate, fd as i64);
        }
        f::KEVENT => {
            // (kq, changelist, nchanges, eventlist, nevents,
            // timeout) — timeout accepted, never waited on
            // (the runtime is tick-driven; readiness is
            // reported as it stands).
            let mut state = cell.borrow_mut();
            match kqueue_of(&state, x[0] as i32) {
                Ok(kq) => {
                    let now = state.libsys.clock.elapsed_ns() / 1_000_000;
                    let mut receipts = Vec::new();
                    if x[1] != 0 && x[2] > 0 {
                        let mut changes = Vec::new();
                        for i in 0..(x[2] as usize).min(1024) {
                            if let Ok(b) = core.read_bytes(x[1] + (i as u64) * 32, 32) {
                                if let Some(ev) = darwin_kernel::events::Kevent::from_bytes(&b) {
                                    changes.push(ev);
                                }
                            }
                        }
                        receipts = kq.borrow_mut().register_receipts(&changes, now);
                    }
                    let readable = |ident: u64| fd_readable(&state, ident as i32, 0).0;
                    let writable = |ident: u64| fd_writable(&state, ident as i32, 0);
                    let mut fired = kq.borrow_mut().pending(now, &readable, &writable);
                    // EVFILT_READ data carries the byte count.
                    for ev in fired.iter_mut() {
                        if ev.filter == darwin_kernel::events::EVFILT_READ {
                            ev.data = fd_readable(&state, ev.ident as i32, 0).1;
                        }
                    }
                    let mut out: Vec<darwin_kernel::events::Kevent> = receipts;
                    out.extend(fired);
                    let cap = (x[4] as usize).min(1024);
                    let count = out.len().min(cap);
                    for (i, ev) in out.iter().take(count).enumerate() {
                        put_bytes(core, x[3] + (i as u64) * 32, &ev.to_bytes());
                    }
                    ret_i64(gate, count as i64);
                }
                Err(e) => fail(core, &mut state, gate, e),
            }
        }
        f::POLL => {
            // (fds, nfds, timeout) — timeout accepted, never
            // waited on, like kevent.
            let mut state = cell.borrow_mut();
            let nfds = (x[1] as usize).min(1024);
            let mut ready = 0i64;
            for i in 0..nfds {
                let base = x[0] + (i as u64) * 8;
                let Ok(b) = core.read_bytes(base, 8) else {
                    continue;
                };
                let fd = i32::from_le_bytes(b[0..4].try_into().unwrap());
                let events = i16::from_le_bytes(b[4..6].try_into().unwrap());
                let mut revents: i16 = 0;
                if fd >= 0 {
                    if !state.libsys.fds.contains_key(&fd) {
                        revents |= 0x20; // POLLNVAL
                    } else {
                        if events & 0x1 != 0 && fd_readable(&state, fd, 0).0 {
                            revents |= 0x1; // POLLIN
                        }
                        if events & 0x4 != 0 && fd_writable(&state, fd, 0) {
                            revents |= 0x4; // POLLOUT
                        }
                        if fd_exception(&state, fd) {
                            revents |= 0x8; // POLLERR
                        }
                    }
                }
                if revents != 0 {
                    ready += 1;
                }
                let _ = core.write_bytes(base + 6, &revents.to_le_bytes());
            }
            ret_i64(gate, ready);
        }
        f::SELECT => {
            // (nfds, readfds, writefds, exceptfds, timeout)
            let mut state = cell.borrow_mut();
            let nfds = (x[0] as i32).clamp(0, 1024);
            let read_set = |core: &BridgeCore, ptr: u64| -> [u8; 128] {
                let mut set = [0u8; 128];
                if ptr != 0 {
                    if let Ok(b) = core.read_bytes(ptr, 128) {
                        set.copy_from_slice(&b);
                    }
                }
                set
            };
            let in_set = |set: &[u8; 128], fd: i32| -> bool {
                fd >= 0 && (set[(fd / 8) as usize] >> (fd % 8)) & 1 == 1
            };
            let rset = read_set(core, x[1]);
            let wset = read_set(core, x[2]);
            let eset = read_set(core, x[3]);
            let mut rout = [0u8; 128];
            let mut wout = [0u8; 128];
            let mut eout = [0u8; 128];
            let mut ready = 0i64;
            for fd in 0..nfds {
                if in_set(&rset, fd) && fd_readable(&state, fd, 0).0 {
                    rout[(fd / 8) as usize] |= 1 << (fd % 8);
                    ready += 1;
                }
                if in_set(&wset, fd) && fd_writable(&state, fd, 0) {
                    wout[(fd / 8) as usize] |= 1 << (fd % 8);
                    ready += 1;
                }
                if in_set(&eset, fd) && fd_exception(&state, fd) {
                    eout[(fd / 8) as usize] |= 1 << (fd % 8);
                    ready += 1;
                }
            }
            if x[1] != 0 {
                put_bytes(core, x[1], &rout);
            }
            if x[2] != 0 {
                put_bytes(core, x[2], &wout);
            }
            if x[3] != 0 {
                put_bytes(core, x[3], &eout);
            }
            ret_i64(gate, ready);
        }
        // --- SCNetworkReachability: the single NECP path ---
        f::SC_REACH_CREATE_NAME => {
            let name = read_cstr_lossy(core, x[1]);
            let target = name
                .parse::<std::net::IpAddr>()
                .ok()
                .map(|ip| crate::guest_sockets::GuestAddr::Inet(std::net::SocketAddr::new(ip, 0)));
            let mut state = cell.borrow_mut();
            let handle = state.libsys.heap_alloc(core, 8, 8);
            state.libsys.reachability.insert(
                handle,
                ReachState {
                    target,
                    callback: 0,
                    context: 0,
                },
            );
            ret(gate, handle);
        }
        f::SC_REACH_CREATE_ADDR => {
            let target = read_sockaddr(core, x[1], 128).ok();
            let mut state = cell.borrow_mut();
            let handle = state.libsys.heap_alloc(core, 8, 8);
            state.libsys.reachability.insert(
                handle,
                ReachState {
                    target,
                    callback: 0,
                    context: 0,
                },
            );
            ret(gate, handle);
        }
        f::SC_REACH_GET_FLAGS => {
            let state = cell.borrow();
            match state.libsys.reachability.get(&x[0]) {
                Some(reach) => {
                    let flags = crate::guest_sockets::reachability_flags(reach.target.as_ref());
                    if x[1] != 0 {
                        let _ = core.write_bytes(x[1], &flags.to_le_bytes());
                    }
                    ret(gate, 1);
                }
                None => ret(gate, 0),
            }
        }
        f::SC_REACH_SET_CALLBACK => {
            let mut state = cell.borrow_mut();
            match state.libsys.reachability.get_mut(&x[0]) {
                Some(reach) => {
                    reach.callback = x[1];
                    // SCNetworkReachabilityContext: version
                    // (8 bytes with padding), then info.
                    reach.context = if x[2] != 0 {
                        core.read_u64(x[2] + 8).unwrap_or(0)
                    } else {
                        0
                    };
                    ret(gate, 1);
                }
                None => ret(gate, 0),
            }
        }
        f::SC_REACH_SCHEDULE => {
            // Fire the callback once with the current flags:
            // the single path is satisfied and never changes.
            let fire = {
                let state = cell.borrow();
                state.libsys.reachability.get(&x[0]).and_then(|reach| {
                    if reach.callback != 0 {
                        Some((
                            reach.callback,
                            crate::guest_sockets::reachability_flags(reach.target.as_ref())
                                as u64,
                            reach.context,
                        ))
                    } else {
                        None
                    }
                })
            };
            match fire {
                Some((callback, flags, context)) => {
                    core.call_guest_fn(callback, &[x[0], flags, context], &[])?;
                    ret(gate, 1);
                }
                None => {
                    let state = cell.borrow();
                    ret(gate, state.libsys.reachability.contains_key(&x[0]) as u64);
                }
            }
        }
        f::SC_REACH_UNSCHEDULE => ret(gate, 1),
        f::SEM_OPEN => {
            let mut state = cell.borrow_mut();
            state.libsys.set_errno(core, ENOSYS);
            ret(gate, u64::MAX);
        }
        f::SEM_CLOSE | f::SEM_WAIT | f::SEM_POST => {
            let mut state = cell.borrow_mut();
            fail(core, &mut state, gate, ENOSYS);
        }
        f::SIGNAL => ret(gate, 0),
        f::SIGACTION => {
            if x[2] != 0 {
                put_bytes(core, x[2], &[0u8; 32]);
            }
            ret(gate, 0);
        }
        f::RAISE => ret(gate, 0),
        f::KILL => {
            let mut state = cell.borrow_mut();
            if x[0] == 0 || x[0] == std::process::id() as u64 {
                ret(gate, 0);
            } else {
                fail(core, &mut state, gate, 3);
            }
        }
        f::MACH_TASK_SELF => ret(gate, 1),
        f::MACH_THREAD_SELF => ret(gate, 2),
        f::VM_ALLOCATE => {
            let mut state = cell.borrow_mut();
            let addr = state.libsys.heap_alloc(core, x[2], 16384);
            if addr == 0 {
                ret(gate, 3); // KERN_NO_SPACE
            } else {
                core.write_u64(x[1], addr);
                ret(gate, 0);
            }
        }
        f::VM_DEALLOCATE => {
            let mut state = cell.borrow_mut();
            state.libsys.heap_free_block(x[1]);
            ret(gate, 0);
        }
        f::VM_PROTECT => ret(gate, 0),
        f::OS_LOG => {
            let mut state = cell.borrow_mut();
            let format = read_cstr_lossy(core, x[3]);
            if !format.is_empty() {
                state.log_lines.push(format!("[os_log] {format}"));
            }
            ret(gate, 0);
        }
        f::OS_LOG_CREATE => {
            ret(gate, core.data_alloc(8, 8));
        }
        f::BACKTRACE => ret(gate, 0),
        f::NS_GET_ARGV => {
            let state = cell.borrow();
            let argv = state.libsys.argv;
            drop(state);
            let slot = core.data_alloc(8, 8);
            core.write_u64(slot, argv);
            ret(gate, slot);
        }
        f::NS_GET_ARGC => {
            let state = cell.borrow();
            let argc = state.libsys.argc;
            drop(state);
            let slot = core.data_alloc(8, 8);
            core.write_u64(slot, argc);
            ret(gate, slot);
        }
        f::NS_GET_MACH_EXECUTE_HEADER => {
            let state = cell.borrow();
            ret(gate, state.libsys.mach_header);
        }
        f::GETRUSAGE => {
            let mut b = [0u8; 144];
            b[32..40].copy_from_slice(&(32i64 * 1024 * 1024).to_le_bytes());
            put_bytes(core, x[1], &b);
            ret(gate, 0);
        }
        f::CF_RETAIN => {
            ret(gate, core.retain(x[0]));
        }
        f::CF_RELEASE => {
            core.release(x[0]);
            ret(gate, 0);
        }
        f::CF_AUTORELEASE => {
            ret(gate, x[0]);
        }
        f::GETSECTIONDATA => {
            let seg = read_cstr_lossy(core, x[1]);
            let sect = read_cstr_lossy(core, x[2]);
            let state = cell.borrow();
            let found = state.libsys.sections.get(&(x[0], seg.clone(), sect.clone())).copied();
            if std::env::var_os("IOS_RUNTIME_TRACE").is_some() {
                eprintln!(
                    "trace: getsectiondata header={:#x} seg={} sect={} -> {:?}",
                    x[0], seg, sect, found
                );
            }
            match found {
                Some((addr, size)) => {
                    if x[3] != 0 {
                        core.write_u64(x[3], size);
                    }
                    ret(gate, addr);
                }
                None => ret(gate, 0),
            }
        }
        f::GETSECTDATA => {
            let seg = read_cstr_lossy(core, x[0]);
            let sect = read_cstr_lossy(core, x[1]);
            let state = cell.borrow();
            match state
                .libsys
                .sections
                .get(&(state.libsys.mach_header, seg, sect))
            {
                Some(&(addr, size)) => {
                    if x[2] != 0 {
                        core.write_u64(x[2], size);
                    }
                    ret(gate, addr);
                }
                None => ret(gate, 0),
            }
        }
        f::GETSECTIONBYNAME | f::GETSECTBYNAMEFROMHEADER => {
            let (header, seg, sect) = if index == f::GETSECTIONBYNAME {
                let state = cell.borrow();
                (
                    state.libsys.mach_header,
                    read_cstr_lossy(core, x[0]),
                    read_cstr_lossy(core, x[1]),
                )
            } else {
                (
                    x[0],
                    read_cstr_lossy(core, x[1]),
                    read_cstr_lossy(core, x[2]),
                )
            };
            let mut state = cell.borrow_mut();
            let key = (header, seg.clone(), sect.clone());
            match state.libsys.sections.get(&key).copied() {
                Some((addr, size)) => {
                    if let Some(&existing) = state.libsys.section_structs.get(&key) {
                        ret(gate, existing);
                        return Ok(());
                    }
                    let struct_addr = core.data_alloc(80, 8);
                    let mut b = [0u8; 80];
                    b[0..sect.len().min(16)]
                        .copy_from_slice(&sect.as_bytes()[..sect.len().min(16)]);
                    b[16..16 + seg.len().min(16)]
                        .copy_from_slice(&seg.as_bytes()[..seg.len().min(16)]);
                    b[32..40].copy_from_slice(&addr.to_le_bytes());
                    b[40..48].copy_from_slice(&size.to_le_bytes());
                    put_bytes(core, struct_addr, &b);
                    state.libsys.section_structs.insert(key, struct_addr);
                    ret(gate, struct_addr);
                }
                None => ret(gate, 0),
            }
        }
        f::GETSEGMENTDATA => {
            let seg = read_cstr_lossy(core, x[1]);
            let state = cell.borrow();
            match state.libsys.segments.get(&(x[0], seg)) {
                Some(&(addr, size, _, _, _)) => {
                    if x[2] != 0 {
                        core.write_u64(x[2], size);
                    }
                    ret(gate, addr);
                }
                None => ret(gate, 0),
            }
        }
        f::GETSEGDATA => {
            let seg = read_cstr_lossy(core, x[0]);
            let state = cell.borrow();
            match state
                .libsys
                .segments
                .get(&(state.libsys.mach_header, seg))
            {
                Some(&(addr, size, _, _, _)) => {
                    if x[1] != 0 {
                        core.write_u64(x[1], size);
                    }
                    ret(gate, addr);
                }
                None => ret(gate, 0),
            }
        }
        _ if index >= f::DISPATCH_ONCE_F => {
            return call_libsys_fn_census(cell, core, index, gate);
        }
        f::GETSEGMENTBYNAMEFROMHEADER => {
            let seg = read_cstr_lossy(core, x[1]);
            let mut state = cell.borrow_mut();
            let key = (x[0], seg.clone());
            match state.libsys.segments.get(&key).copied() {
                Some((addr, size, fileoff, initprot, nsects)) => {
                    if let Some(&existing) = state.libsys.segment_structs.get(&key) {
                        ret(gate, existing);
                        return Ok(());
                    }
                    let struct_addr = core.data_alloc(72, 8);
                    let mut b = [0u8; 72];
                    b[0..4].copy_from_slice(&0x19u32.to_le_bytes());
                    b[4..8].copy_from_slice(&72u32.to_le_bytes());
                    b[8..8 + seg.len().min(16)]
                        .copy_from_slice(&seg.as_bytes()[..seg.len().min(16)]);
                    b[24..32].copy_from_slice(&addr.to_le_bytes());
                    b[32..40].copy_from_slice(&size.to_le_bytes());
                    b[40..48].copy_from_slice(&fileoff.to_le_bytes());
                    b[48..56].copy_from_slice(&size.to_le_bytes());
                    b[56..60].copy_from_slice(&initprot.to_le_bytes());
                    b[60..64].copy_from_slice(&initprot.to_le_bytes());
                    b[64..68].copy_from_slice(&nsects.to_le_bytes());
                    put_bytes(core, struct_addr, &b);
                    state.libsys.segment_structs.insert(key, struct_addr);
                    ret(gate, struct_addr);
                }
                None => ret(gate, 0),
            }
        }
        _ => {
            ret(gate, 0);
        }
    }
    Ok(())
}

fn invert3(m: [[f64; 3]; 3]) -> Option<[[f64; 3]; 3]> {
    let det = m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1])
        - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
        + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0]);
    if det == 0.0 {
        return None;
    }
    let inv_det = 1.0 / det;
    Some([
        [
            (m[1][1] * m[2][2] - m[1][2] * m[2][1]) * inv_det,
            (m[0][2] * m[2][1] - m[0][1] * m[2][2]) * inv_det,
            (m[0][1] * m[1][2] - m[0][2] * m[1][1]) * inv_det,
        ],
        [
            (m[1][2] * m[2][0] - m[1][0] * m[2][2]) * inv_det,
            (m[0][0] * m[2][2] - m[0][2] * m[2][0]) * inv_det,
            (m[0][2] * m[1][0] - m[0][0] * m[1][2]) * inv_det,
        ],
        [
            (m[1][0] * m[2][1] - m[1][1] * m[2][0]) * inv_det,
            (m[0][1] * m[2][0] - m[0][0] * m[2][1]) * inv_det,
            (m[0][0] * m[1][1] - m[0][1] * m[1][0]) * inv_det,
        ],
    ])
}

fn invert4(m: [[f64; 4]; 4]) -> Option<[[f64; 4]; 4]> {
    let mut a = [[0f64; 8]; 4];
    for i in 0..4 {
        for j in 0..4 {
            a[i][j] = m[i][j];
        }
        a[i][4 + i] = 1.0;
    }
    for col in 0..4 {
        let mut pivot = col;
        for row in col + 1..4 {
            if a[row][col].abs() > a[pivot][col].abs() {
                pivot = row;
            }
        }
        if a[pivot][col].abs() < 1e-300 {
            return None;
        }
        a.swap(col, pivot);
        let div = a[col][col];
        for j in 0..8 {
            a[col][j] /= div;
        }
        for row in 0..4 {
            if row != col {
                let factor = a[row][col];
                for j in 0..8 {
                    a[row][j] -= factor * a[col][j];
                }
            }
        }
    }
    let mut out = [[0f64; 4]; 4];
    for i in 0..4 {
        for j in 0..4 {
            out[i][j] = a[i][4 + j];
        }
    }
    Some(out)
}

fn erf_approx(x: f64) -> f64 {
    let sign = if x < 0.0 { -1.0 } else { 1.0 };
    let x = x.abs();
    let t = 1.0 / (1.0 + 0.3275911 * x);
    let poly = t
        * (0.254829592
            + t * (-0.284496736
                + t * (1.421413741 + t * (-1.453152027 + t * 1.061405429))));
    sign * (1.0 - poly * (-x * x).exp())
}

fn lgamma_lanczos(x: f64) -> (f64, i32) {
    const COEFF: [f64; 9] = [
        0.99999999999980993,
        676.5203681218851,
        -1259.1392167224028,
        771.32342877765313,
        -176.61502916214059,
        12.507343278686905,
        -0.13857109526572012,
        9.9843695780195716e-6,
        1.5056327351493116e-7,
    ];
    if x < 0.5 {
        // Reflection: Gamma(1-x) * Gamma(x) = pi / sin(pi x).
        let (lg, _) = lgamma_lanczos(1.0 - x);
        let s = (std::f64::consts::PI * x).sin();
        let sign = if s < 0.0 { -1 } else { 1 };
        return (std::f64::consts::PI.ln() - s.abs().ln() - lg, sign);
    }
    let z = x - 1.0;
    let mut sum = COEFF[0];
    for (i, c) in COEFF.iter().enumerate().skip(1) {
        sum += c / (z + i as f64);
    }
    let t = z + 7.5;
    let value = 0.5 * (2.0 * std::f64::consts::PI).ln() + (z + 0.5) * t.ln() - t + sum.ln();
    (value, 1)
}

fn bessel_j0(x: f64) -> f64 {
    let ax = x.abs();
    if ax < 8.0 {
        let mut sum = 0.0f64;
        let mut term = 1.0f64;
        let half = x / 2.0;
        for k in 0..40 {
            if k > 0 {
                term *= -(half * half) / ((k as f64) * (k as f64));
            }
            sum += term;
            if term.abs() < 1e-16 {
                break;
            }
        }
        sum
    } else {
        (2.0 / (std::f64::consts::PI * ax)).sqrt() * (ax - std::f64::consts::FRAC_PI_4).cos()
    }
}

fn bessel_j1(x: f64) -> f64 {
    let ax = x.abs();
    if ax < 8.0 {
        let half = x / 2.0;
        let mut sum = 0.0f64;
        let mut term = half;
        for k in 0..40 {
            if k > 0 {
                term *= -(half * half) / ((k as f64) * ((k + 1) as f64));
            }
            sum += term;
            if term.abs() < 1e-16 {
                break;
            }
        }
        sum
    } else {
        (2.0 / (std::f64::consts::PI * ax)).sqrt()
            * (ax - 3.0 * std::f64::consts::FRAC_PI_4).cos()
            * x.signum()
    }
}

fn bessel_jn(n: i32, x: f64) -> f64 {
    if n == 0 {
        return bessel_j0(x);
    }
    if n == 1 {
        return bessel_j1(x);
    }
    let negative = n < 0;
    let n = n.unsigned_abs() as usize;
    let half = x / 2.0;
    // Series: sum (-1)^k (x/2)^(2k+n) / (k! (k+n)!).
    let mut term = half.powi(n as i32);
    for i in 1..=n {
        term /= i as f64;
    }
    let mut sum = term;
    for k in 1..60 {
        term *= -(half * half) / ((k as f64) * ((k + n) as f64));
        sum += term;
        if term.abs() < 1e-16 {
            break;
        }
    }
    if negative && n % 2 == 1 {
        -sum
    } else {
        sum
    }
}

fn bessel_y0(x: f64) -> f64 {
    if x <= 0.0 {
        return f64::NAN;
    }
    if x < 8.0 {
        let half = x / 2.0;
        let gamma = 0.5772156649015329f64;
        let mut series = 0.0f64;
        let mut term = 1.0f64;
        let mut harmonic = 0.0f64;
        for k in 1..40 {
            term *= -(half * half) / ((k as f64) * (k as f64));
            harmonic += 1.0 / k as f64;
            series += -term * harmonic;
            if term.abs() < 1e-16 {
                break;
            }
        }
        (2.0 / std::f64::consts::PI) * ((half.ln() + gamma) * bessel_j0(x) + series)
    } else {
        (2.0 / (std::f64::consts::PI * x)).sqrt() * (x - std::f64::consts::FRAC_PI_4).sin()
    }
}

fn bessel_y1(x: f64) -> f64 {
    if x <= 0.0 {
        return f64::NAN;
    }
    if x < 8.0 {
        let gamma = 0.5772156649015329f64;
        let half = x / 2.0;
        let j1 = bessel_j1(x);
        let mut series = 0.0f64;
        let mut term = half;
        let mut harmonic = 1.0f64;
        for k in 1..40 {
            term *= -(half * half) / ((k as f64) * ((k + 1) as f64));
            harmonic += 1.0 / (k + 1) as f64;
            series += -term * harmonic;
            if term.abs() < 1e-16 {
                break;
            }
        }
        -2.0 / (std::f64::consts::PI * x)
            + (2.0 / std::f64::consts::PI) * ((half.ln() + gamma) * j1 + series)
    } else {
        (2.0 / (std::f64::consts::PI * x)).sqrt()
            * (x - 3.0 * std::f64::consts::FRAC_PI_4).sin()
    }
}

fn bessel_yn(n: i32, x: f64) -> f64 {
    if n == 0 {
        return bessel_y0(x);
    }
    if n == 1 {
        return bessel_y1(x);
    }
    let negative = n < 0;
    let n = n.unsigned_abs();
    let mut y_prev = bessel_y0(x);
    let mut y_curr = bessel_y1(x);
    for k in 1..n {
        let y_next = (2.0 * k as f64 / x) * y_curr - y_prev;
        y_prev = y_curr;
        y_curr = y_next;
    }
    if negative && n % 2 == 1 {
        -y_curr
    } else {
        y_curr
    }
}

fn nextafter_f64(x: f64, y: f64) -> f64 {
    if x.is_nan() || y.is_nan() {
        return f64::NAN;
    }
    if x == y {
        return y;
    }
    if x == 0.0 {
        return f64::from_bits(if y > 0.0 { 1 } else { (1u64 << 63) | 1 });
    }
    let bits = x.to_bits();
    let next = if (y > x) == (x > 0.0) {
        bits + 1
    } else {
        bits - 1
    };
    f64::from_bits(next)
}

fn eval_math(core: &mut BridgeCore, kind: u32, gate: &mut DirectGate) -> Result<(), BridgeError> {
    let x = gate.x;
    if kind >= 100 {
        let a = arg_f32(gate, 0) as f64;
        let b = arg_f32(gate, 1) as f64;
        let value = match kind {
            100 => a.sin(),
            101 => a.cos(),
            102 => a.tan(),
            103 => a.asin(),
            104 => a.acos(),
            105 => a.atan(),
            106 => a.sinh(),
            107 => a.cosh(),
            108 => a.tanh(),
            109 => a.asinh(),
            110 => a.acosh(),
            111 => a.atanh(),
            112 => a.exp(),
            113 => a.exp2(),
            114 => a.exp_m1(),
            115 => a.ln(),
            116 => a.log2(),
            117 => a.log10(),
            118 => a.ln_1p(),
            119 => a.sqrt(),
            120 => a.cbrt(),
            121 => erf_approx(a),
            122 => 1.0 - erf_approx(a),
            123 => {
                let (lg, sign) = lgamma_lanczos(a);
                sign as f64 * lg.exp()
            }
            128 => a.abs(),
            129 => a.floor(),
            130 => a.ceil(),
            131 => a.round(),
            132 => a.trunc(),
            133 => a.round_ties_even(),
            134 => {
                if a == 0.0 {
                    f64::NEG_INFINITY
                } else if a.is_nan() {
                    f64::NAN
                } else if a.is_infinite() {
                    f64::INFINITY
                } else {
                    a.abs().log2().floor()
                }
            }
            140 => a.atan2(b),
            141 => a.powf(b),
            142 => a.hypot(b),
            143 => a % b,
            144 => {
                let q = (a / b).round_ties_even();
                a - q * b
            }
            145 => {
                if a.is_nan() || b.is_nan() {
                    f64::NAN
                } else {
                    (a - b).max(0.0)
                }
            }
            146 => {
                let next = nextafter_f64(a, b);
                next as f32 as f64
            }
            147 => a.abs().copysign(b),
            148 => a.max(b),
            149 => a.min(b),
            150 => a * 2f64.powi(x[0] as i32),
            153 => {
                let (lg, sign) = lgamma_lanczos(a);
                if x[0] != 0 {
                    put_bytes(core, x[0], &sign.to_le_bytes());
                }
                lg
            }
            154 => f64::NAN,
            155 => {
                let (mantissa, exp) = frexp(a);
                if x[0] != 0 {
                    put_bytes(core, x[0], &exp.to_le_bytes());
                }
                mantissa
            }
            156 => {
                if x[0] != 0 {
                    put_bytes(core, x[0], &(a.trunc() as f32).to_le_bytes());
                }
                a.fract()
            }
            157 => a.mul_add(b, arg_f32(gate, 2) as f64),
            158 => {
                let q = (a / b).round_ties_even();
                if x[0] != 0 {
                    let quo = (q as i64 & 7) as i32 * if q < 0.0 { -1 } else { 1 };
                    put_bytes(core, x[0], &quo.to_le_bytes());
                }
                a - q * b
            }
            _ => 0.0,
        };
        ret_f32(gate, value as f32);
        return Ok(());
    }
    let a = arg_f64(gate, 0);
    let b = arg_f64(gate, 1);
    let value = match kind {
        0 => a.sin(),
        1 => a.cos(),
        2 => a.tan(),
        3 => a.asin(),
        4 => a.acos(),
        5 => a.atan(),
        6 => a.sinh(),
        7 => a.cosh(),
        8 => a.tanh(),
        9 => a.asinh(),
        10 => a.acosh(),
        11 => a.atanh(),
        12 => a.exp(),
        13 => a.exp2(),
        14 => a.exp_m1(),
        15 => a.ln(),
        16 => a.log2(),
        17 => a.log10(),
        18 => a.ln_1p(),
        19 => a.sqrt(),
        20 => a.cbrt(),
        21 => erf_approx(a),
        22 => 1.0 - erf_approx(a),
        23 => {
            let (lg, sign) = lgamma_lanczos(a);
            sign as f64 * lg.exp()
        }
        24 => bessel_j0(a),
        25 => bessel_j1(a),
        26 => bessel_y0(a),
        27 => bessel_y1(a),
        28 => a.abs(),
        29 => a.floor(),
        30 => a.ceil(),
        31 => a.round(),
        32 => a.trunc(),
        33 => a.round_ties_even(),
        34 => {
            if a == 0.0 {
                f64::NEG_INFINITY
            } else if a.is_nan() {
                f64::NAN
            } else if a.is_infinite() {
                f64::INFINITY
            } else {
                a.abs().log2().floor()
            }
        }
        35 => 10f64.powf(a),
        40 => a.atan2(b),
        41 => a.powf(b),
        42 => a.hypot(b),
        43 => a % b,
        44 => {
            let q = (a / b).round_ties_even();
            a - q * b
        }
        45 => {
            if a.is_nan() || b.is_nan() {
                f64::NAN
            } else {
                (a - b).max(0.0)
            }
        }
        46 => nextafter_f64(a, b),
        47 => a.abs().copysign(b),
        48 => a.max(b),
        49 => a.min(b),
        50 => a * 2f64.powi(x[0] as i32),
        51 => bessel_jn(x[0] as i32, a),
        52 => bessel_yn(x[0] as i32, a),
        53 => {
            let (lg, sign) = lgamma_lanczos(a);
            if x[0] != 0 {
                put_bytes(core, x[0], &sign.to_le_bytes());
            }
            lg
        }
        54 => f64::NAN,
        55 => {
            let (mantissa, exp) = frexp(a);
            if x[0] != 0 {
                put_bytes(core, x[0], &exp.to_le_bytes());
            }
            mantissa
        }
        56 => {
            if x[0] != 0 {
                put_bytes(core, x[0], &a.trunc().to_le_bytes());
            }
            a.fract()
        }
        57 => a.mul_add(b, arg_f64(gate, 2)),
        58 => {
            let q = (a / b).round_ties_even();
            if x[0] != 0 {
                let quo = (q as i64 & 7) as i32 * if q < 0.0 { -1 } else { 1 };
                put_bytes(core, x[0], &quo.to_le_bytes());
            }
            a - q * b
        }
        _ => 0.0,
    };
    ret_f64(gate, value);
    Ok(())
}

fn frexp(x: f64) -> (f64, i32) {
    if x == 0.0 || !x.is_finite() {
        return (x, 0);
    }
    let bits = x.to_bits();
    let exp = ((bits >> 52) & 0x7ff) as i32 - 1022;
    let mantissa_bits = (bits & !(0x7ffu64 << 52)) | (1022u64 << 52);
    (f64::from_bits(mantissa_bits), exp)
}

fn fire_source_event(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    source: u64,
    handler: u64,
) -> Result<(), BridgeError> {
    if handler == 0 {
        return Ok(());
    }
    let is_f = cell.borrow().libsys.source_f_handlers.contains(&source);
    if is_f {
        core.call_guest_fn(handler, &[source], &[])?;
        Ok(())
    } else {
        run_block_arg(core, handler, &[])
    }
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    // Howard Hinnant's civil_from_days (days since 1970-01-01).
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 } as i64;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn fill_tm(core: &mut BridgeCore, addr: u64, epoch: i64) {
    let days = epoch.div_euclid(86400);
    let secs = epoch.rem_euclid(86400);
    let (year, month, day) = civil_from_days(days);
    let wday = (days + 4).rem_euclid(7); // 1970-01-01 was Thursday
    let yday = days - days_from_civil(year, 1, 1);
    let mut b = [0u8; 56];
    let fields = [
        (secs % 60) as i32,
        ((secs / 60) % 60) as i32,
        (secs / 3600) as i32,
        day as i32,
        month as i32 - 1,
        (year - 1900) as i32,
        wday as i32,
        yday as i32,
        0,
    ];
    for (i, value) in fields.iter().enumerate() {
        b[i * 4..i * 4 + 4].copy_from_slice(&value.to_le_bytes());
    }
    put_bytes(core, addr, &b);
    let zone = core.data_alloc(4, 1);
    write_cstr(core, zone, "UTC", 4);
    core.write_u64(addr + 48, zone);
}

fn read_tm(core: &BridgeCore, addr: u64) -> [i32; 9] {
    let b = guest_bytes(core, addr, 36);
    let mut out = [0i32; 9];
    for i in 0..9 {
        if b.len() >= i * 4 + 4 {
            out[i] = i32::from_le_bytes(b[i * 4..i * 4 + 4].try_into().unwrap());
        }
    }
    out
}

fn cxx_string_read(core: &BridgeCore, addr: u64) -> String {
    let b = guest_bytes(core, addr, 24);
    if b.len() < 24 {
        return String::new();
    }
    if b[0] & 1 == 0 {
        let len = (b[0] >> 1) as usize;
        String::from_utf8_lossy(&b[1..1 + len.min(22)]).to_string()
    } else {
        let size = u64::from_le_bytes(b[8..16].try_into().unwrap()) as usize;
        let ptr = u64::from_le_bytes(b[16..24].try_into().unwrap());
        let bytes = guest_bytes(core, ptr, size);
        String::from_utf8_lossy(&bytes).to_string()
    }
}

fn cxx_string_write(state: &mut HleState, core: &mut BridgeCore, addr: u64, text: &str) {
    let old = guest_bytes(core, addr, 24);
    if old.len() == 24 && old[0] & 1 == 1 {
        let ptr = u64::from_le_bytes(old[16..24].try_into().unwrap());
        state.libsys.heap_free_block(ptr);
    }
    let mut b = [0u8; 24];
    if text.len() <= 22 {
        b[0] = (text.len() as u8) << 1;
        b[1..1 + text.len()].copy_from_slice(text.as_bytes());
        put_bytes(core, addr, &b);
    } else {
        let cap = (text.len() + 1) as u64;
        let ptr = state.libsys.heap_alloc(core, cap, 16);
        if ptr != 0 {
            let mut bytes = text.as_bytes().to_vec();
            bytes.push(0);
            put_bytes(core, ptr, &bytes);
        }
        b[0..8].copy_from_slice(&(cap | 1).to_le_bytes());
        b[8..16].copy_from_slice(&(text.len() as u64).to_le_bytes());
        b[16..24].copy_from_slice(&ptr.to_le_bytes());
        put_bytes(core, addr, &b);
    }
}

fn fill_statfs(core: &mut BridgeCore, addr: u64) {
    // One source for total and free: the host filesystem
    // holding the guest sandbox, so used = total - free is
    // always >= 0 and matches the kernel statfs surface.
    // Sandbox files already live on that filesystem, so
    // host free accounts for them. Fallback is the prior
    // fixed geometry (1,000,000 x 4096, half free), never
    // zeros.
    let fs = darwin_kernel::round4::host_statfs(&sandbox_base()).unwrap_or(
        darwin_kernel::round4::GuestStatfs {
            block_size: 4096,
            total_blocks: 1_000_000,
            free_blocks: 500_000,
            available_blocks: 500_000,
            total_files: 100_000,
            free_files: 50_000,
        },
    );
    let mut b = vec![0u8; 2168];
    b[0..4].copy_from_slice(&(fs.block_size as u32).to_le_bytes());
    b[4..8].copy_from_slice(&(fs.block_size as i32).to_le_bytes());
    b[8..16].copy_from_slice(&fs.total_blocks.to_le_bytes());
    b[16..24].copy_from_slice(&fs.free_blocks.to_le_bytes());
    b[24..32].copy_from_slice(&fs.available_blocks.to_le_bytes());
    b[32..40].copy_from_slice(&fs.total_files.to_le_bytes());
    b[40..48].copy_from_slice(&fs.free_files.to_le_bytes());
    b[64..69].copy_from_slice(b"apfs\0");
    b[80..82].copy_from_slice(b"/\0");
    b[1104..1115].copy_from_slice(b"/dev/disk0s1");
    put_bytes(core, addr, &b);
}

fn call_libsys_fn_census(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    index: u32,
    gate: &mut DirectGate,
) -> Result<(), BridgeError> {
    use libsys_fn as f;
    let x = gate.x;
    match index {
        f::DISPATCH_ONCE_F => {
            let predicate = core.read_u64(x[0]).unwrap_or(0);
            if predicate != u64::MAX {
                core.call_guest_fn(x[2], &[x[1]], &[])?;
                core.write_u64(x[0], u64::MAX);
            }
            ret(gate, 0);
        }
        f::DISPATCH_ASYNC_F | f::DISPATCH_SYNC_F => {
            core.call_guest_fn(x[2], &[x[1]], &[])?;
            ret(gate, 0);
        }
        f::DISPATCH_AFTER_F => {
            core.call_guest_fn(x[3], &[x[2]], &[])?;
            ret(gate, 0);
        }
        f::DISPATCH_GROUP_ASYNC_F => {
            {
                let mut state = cell.borrow_mut();
                state
                    .groups
                    .entry(x[0])
                    .or_insert(crate::hle_dispatch::GroupState {
                        count: 0,
                        pending_blocks: Vec::new(),
                    })
                    .count += 1;
            }
            core.call_guest_fn(x[3], &[x[2]], &[])?;
            let ready = {
                let mut state = cell.borrow_mut();
                match state.groups.get_mut(&x[0]) {
                    Some(group) => {
                        group.count -= 1;
                        if group.count <= 0 {
                            std::mem::take(&mut group.pending_blocks)
                        } else {
                            Vec::new()
                        }
                    }
                    None => Vec::new(),
                }
            };
            for block in ready {
                run_block_arg(core, block, &[])?;
            }
            ret(gate, 0);
        }
        f::DISPATCH_ACTIVATE => {
            let (registration, event) = {
                let mut state = cell.borrow_mut();
                match state.libsys.dispatch_sources.get_mut(&x[0]) {
                    Some(source) => {
                        let first = !source.resumed;
                        source.resumed = true;
                        let event = if !source.cancelled
                            && source.timer.map(|(start, _, _)| start == 0).unwrap_or(false)
                        {
                            source.event_handler
                        } else {
                            0
                        };
                        (if first { source.registration_handler } else { 0 }, event)
                    }
                    None => (0, 0),
                }
            };
            run_block_arg(core, registration, &[])?;
            fire_source_event(cell, core, x[0], event)?;
            ret(gate, 0);
        }
        f::DISPATCH_RELEASE => ret(gate, 0),
        f::DISPATCH_SET_CONTEXT => {
            let mut state = cell.borrow_mut();
            state.libsys.queue_specifics.insert((x[0], u64::MAX), x[1]);
            ret(gate, 0);
        }
        f::DISPATCH_GET_CONTEXT => {
            let state = cell.borrow();
            ret(
                gate,
                state
                    .libsys
                    .queue_specifics
                    .get(&(x[0], u64::MAX))
                    .copied()
                    .unwrap_or(0),
            );
        }
        f::DISPATCH_SOURCE_SET_EVENT_HANDLER_F => {
            let mut state = cell.borrow_mut();
            if let Some(source) = state.libsys.dispatch_sources.get_mut(&x[0]) {
                source.event_handler = x[1];
            }
            state.libsys.source_f_handlers.insert(x[0]);
            ret(gate, 0);
        }
        f::OS_LOG_IMPL => {
            let format = read_cstr_lossy(core, x[3]);
            let mut state = cell.borrow_mut();
            if !format.is_empty() {
                state.log_lines.push(format!("[os_log] {format}"));
            }
            ret(gate, 0);
        }
        f::OS_LOG_TYPE_ENABLED => ret(gate, 1),
        f::OS_SIGNPOST => ret(gate, 0),
        f::UUID_GENERATE => {
            let mut buf = [0u8; 16];
            let mut state = cell.borrow_mut();
            state.libsys.fill_random(&mut buf);
            buf[6] = (buf[6] & 0x0f) | 0x40;
            buf[8] = (buf[8] & 0x3f) | 0x80;
            put_bytes(core, x[0], &buf);
            ret(gate, 0);
        }
        f::UUID_CLEAR => {
            put_bytes(core, x[0], &[0u8; 16]);
            ret(gate, 0);
        }
        f::UUID_COMPARE => {
            let a = guest_bytes(core, x[0], 16);
            let b = guest_bytes(core, x[1], 16);
            ret_i64(gate, a.cmp(&b) as i64);
        }
        f::UUID_COPY => {
            let bytes = guest_bytes(core, x[1], 16);
            put_bytes(core, x[0], &bytes);
            ret(gate, 0);
        }
        f::UUID_IS_NULL => {
            let bytes = guest_bytes(core, x[0], 16);
            ret(gate, u64::from(bytes.iter().all(|&b| b == 0)));
        }
        f::UUID_PARSE => {
            let text = read_cstr_lossy(core, x[0]);
            let hex: String = text.chars().filter(|c| *c != '-').collect();
            if hex.len() != 32 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
                ret_i64(gate, -1);
                return Ok(());
            }
            let mut buf = [0u8; 16];
            for i in 0..16 {
                buf[i] = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap_or(0);
            }
            put_bytes(core, x[1], &buf);
            ret(gate, 0);
        }
        f::UUID_UNPARSE => {
            let bytes = guest_bytes(core, x[0], 16);
            if bytes.len() < 16 {
                ret(gate, 0);
                return Ok(());
            }
            let text = format!(
                "{:02X}{:02X}{:02X}{:02X}-{:02X}{:02X}-{:02X}{:02X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}",
                bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
                bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14],
                bytes[15]
            );
            write_cstr(core, x[1], &text, 37);
            ret(gate, 0);
        }
        f::GMTIME | f::LOCALTIME => {
            let epoch = core.read_u64(x[0]).unwrap_or(0) as i64;
            if x[1] != 0 {
                fill_tm(core, x[1], epoch);
                ret(gate, x[1]);
            } else {
                let mut state = cell.borrow_mut();
                if state.libsys.tm_buf == 0 {
                    state.libsys.tm_buf = core.data_alloc(56, 8);
                }
                let buf = state.libsys.tm_buf;
                drop(state);
                fill_tm(core, buf, epoch);
                ret(gate, buf);
            }
        }
        f::MKTIME => {
            let tm = read_tm(core, x[0]);
            let days = days_from_civil(tm[5] as i64 + 1900, (tm[4] + 1) as u32, tm[3] as u32);
            let epoch = days * 86400 + tm[2] as i64 * 3600 + tm[1] as i64 * 60 + tm[0] as i64;
            ret_i64(gate, epoch);
        }
        f::STRFTIME => {
            let format = read_cstr_lossy(core, x[2]);
            let tm = read_tm(core, x[3]);
            let days = days_from_civil(tm[5] as i64 + 1900, (tm[4] + 1) as u32, tm[3] as u32);
            let epoch = days * 86400 + tm[2] as i64 * 3600 + tm[1] as i64 * 60 + tm[0] as i64;
            let months = [
                "January", "February", "March", "April", "May", "June", "July", "August",
                "September", "October", "November", "December",
            ];
            let weekdays = [
                "Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday",
            ];
            let mut out = String::new();
            let mut chars = format.chars();
            while let Some(c) = chars.next() {
                if c != '%' {
                    out.push(c);
                    continue;
                }
                match chars.next() {
                    Some('Y') => out.push_str(&format!("{}", tm[5] + 1900)),
                    Some('m') => out.push_str(&format!("{:02}", tm[4] + 1)),
                    Some('d') => out.push_str(&format!("{:02}", tm[3])),
                    Some('e') => out.push_str(&format!("{:2}", tm[3])),
                    Some('H') => out.push_str(&format!("{:02}", tm[2])),
                    Some('M') => out.push_str(&format!("{:02}", tm[1])),
                    Some('S') => out.push_str(&format!("{:02}", tm[0])),
                    Some('F') => out.push_str(&format!(
                        "{}-{:02}-{:02}",
                        tm[5] + 1900,
                        tm[4] + 1,
                        tm[3]
                    )),
                    Some('T') => out.push_str(&format!("{:02}:{:02}:{:02}", tm[2], tm[1], tm[0])),
                    Some('z') => out.push_str("+0000"),
                    Some('Z') => out.push_str("UTC"),
                    Some('a') => out.push_str(&weekdays[tm[6] as usize % 7][..3]),
                    Some('A') => out.push_str(weekdays[tm[6] as usize % 7]),
                    Some('b') | Some('h') => {
                        out.push_str(&months[tm[4] as usize % 12][..3])
                    }
                    Some('B') => out.push_str(months[tm[4] as usize % 12]),
                    Some('j') => out.push_str(&format!("{:03}", tm[7] + 1)),
                    Some('p') => out.push_str(if tm[2] < 12 { "AM" } else { "PM" }),
                    Some('s') => out.push_str(&epoch.to_string()),
                    Some('%') => out.push('%'),
                    Some(other) => {
                        out.push('%');
                        out.push(other);
                    }
                    None => out.push('%'),
                }
            }
            let max = x[1] as usize;
            if out.len() >= max {
                ret(gate, 0);
            } else {
                write_cstr(core, x[0], &out, max);
                ret(gate, out.len() as u64);
            }
        }
        f::TZSET => ret(gate, 0),
        f::TOUPPER => {
            let c = x[0] as u8;
            ret(gate, c.to_ascii_uppercase() as u64);
        }
        f::TOLOWER => {
            let c = x[0] as u8;
            ret(gate, c.to_ascii_lowercase() as u64);
        }
        f::MEMCPY_CHK | f::MEMMOVE_CHK => {
            let bytes = guest_bytes(core, x[1], x[2] as usize);
            put_bytes(core, x[0], &bytes);
            ret(gate, x[0]);
        }
        f::MEMSET_CHK => {
            let buf = vec![x[1] as u8; x[2] as usize];
            put_bytes(core, x[0], &buf);
            ret(gate, x[0]);
        }
        f::STRCAT_CHK => {
            let dst = read_cstr_lossy(core, x[0]);
            let src = read_cstr_lossy(core, x[1]);
            let combined = format!("{dst}{src}");
            write_cstr(core, x[0], &combined, combined.len() + 1);
            ret(gate, x[0]);
        }
        f::STRLCAT_CHK | f::STRLCAT => {
            let dst = read_cstr_lossy(core, x[0]);
            let src = read_cstr_lossy(core, x[1]);
            let size = x[2] as usize;
            let total = dst.len() + src.len();
            if size > dst.len() {
                let room = size - dst.len() - 1;
                let combined = format!("{dst}{}", &src[..src.len().min(room)]);
                write_cstr(core, x[0], &combined, size);
            }
            ret(gate, total as u64);
        }
        f::STRLCPY => {
            let src = read_cstr_lossy(core, x[1]);
            write_cstr(core, x[0], &src, x[2] as usize);
            ret(gate, src.len() as u64);
        }
        f::STRNLEN => {
            let text = read_cstr_lossy(core, x[0]);
            ret(gate, text.len().min(x[1] as usize) as u64);
        }
        f::STRSPN | f::STRCSPN => {
            let text = read_cstr_lossy(core, x[0]);
            let set = read_cstr_lossy(core, x[1]);
            let mut n = 0usize;
            for c in text.chars() {
                let in_set = set.contains(c);
                if (index == f::STRSPN) == in_set {
                    n += c.len_utf8();
                } else {
                    break;
                }
            }
            ret(gate, n as u64);
        }
        f::STRNCASECMP => {
            let a = read_cstr_lossy(core, x[0]).to_lowercase();
            let b = read_cstr_lossy(core, x[1]).to_lowercase();
            let limit = x[2] as usize;
            let mut result = 0i64;
            for i in 0..limit {
                let ca = a.as_bytes().get(i).copied().unwrap_or(0);
                let cb = b.as_bytes().get(i).copied().unwrap_or(0);
                if ca != cb {
                    result = ca as i64 - cb as i64;
                    break;
                }
                if ca == 0 {
                    break;
                }
            }
            ret_i64(gate, result);
        }
        f::STRTOD_L => {
            let text = read_cstr_lossy(core, x[0]);
            let (value, consumed) = parse_float_prefix(&text);
            if x[1] != 0 {
                core.write_u64(x[1], x[0] + consumed as u64);
            }
            ret_f64(gate, value);
        }
        f::SSCANF => {
            let input = read_cstr_lossy(core, x[0]);
            let format = read_cstr_lossy(core, x[1]);
            let mut va = VaCursor { addr: gate.sp, index: 0 };
            let assigned = sscanf_into(core, &input, &format, &mut va);
            ret_i64(gate, assigned);
        }
        f::GETLINE => {
            let mut state = cell.borrow_mut();
            let file = x[2];
            let mut line: Vec<u8> = Vec::new();
            loop {
                let mut one = [0u8; 1];
                let n = read_file_bytes(&mut state, file, &mut one);
                if n <= 0 {
                    break;
                }
                line.push(one[0]);
                if one[0] == b'\n' {
                    break;
                }
            }
            if line.is_empty() {
                ret_i64(gate, -1);
                return Ok(());
            }
            let mut capacity = core.read_u64(x[1]).unwrap_or(0);
            let mut buffer = core.read_u64(x[0]).unwrap_or(0);
            if capacity < line.len() as u64 + 1 {
                capacity = (line.len() as u64 + 1).next_power_of_two();
                buffer = state.libsys.heap_alloc(core, capacity, 16);
                core.write_u64(x[0], buffer);
                core.write_u64(x[1], capacity);
            }
            line.push(0);
            put_bytes(core, buffer, &line);
            ret_i64(gate, line.len() as i64 - 1);
        }
        f::NS_GET_EXECUTABLE_PATH => {
            let state = cell.borrow();
            let prog = if state.libsys.progname.is_empty() {
                "GuestApp".to_string()
            } else {
                state.libsys.progname.clone()
            };
            drop(state);
            let path = format!(
                "/private/var/containers/Bundle/Application/GuestApp/{prog}.app/{prog}"
            );
            let capacity = core.read_u64(x[1]).unwrap_or(0) as usize;
            if capacity < path.len() + 1 {
                core.write_u64(x[1], path.len() as u64 + 1);
                ret_i64(gate, -1);
            } else {
                write_cstr(core, x[0], &path, capacity);
                core.write_u64(x[1], path.len() as u64 + 1);
                ret(gate, 0);
            }
        }
        f::CONFSTR => {
            let value = match x[0] {
                65537 => "/tmp/",
                65536 => "/var/mobile/Library/Caches/",
                _ => "",
            };
            if value.is_empty() {
                ret(gate, 0);
            } else {
                write_cstr(core, x[1], value, x[2] as usize);
                ret(gate, value.len() as u64 + 1);
            }
        }
        f::SYSDIR_ENUM => ret(gate, 0),
        f::ENOSYS_FAIL => {
            let mut state = cell.borrow_mut();
            fail(core, &mut state, gate, ENOSYS);
        }
        f::FTS_OPEN => ret(gate, 0),
        f::NOOP_ZERO => ret(gate, 0),
        f::GETPWNAM_R | f::GETPWUID_R => {
            // struct passwd: name, passwd, uid, gid, change,
            // class, gecos, dir, shell, expire.
            let pwd = x[1];
            let name = core.data_alloc(8, 1);
            write_cstr(core, name, "mobile", 8);
            let dir = core.data_alloc(64, 1);
            write_cstr(
                core,
                dir,
                "/var/mobile/Containers/Data/Application/GuestApp",
                64,
            );
            let shell = core.data_alloc(8, 1);
            write_cstr(core, shell, "/bin/sh", 8);
            core.write_u64(pwd, name);
            core.write_u64(pwd + 8, name);
            core.write_u64(pwd + 16, 501 | (20u64 << 32));
            core.write_u64(pwd + 24, 0);
            core.write_u64(pwd + 32, name);
            core.write_u64(pwd + 40, name);
            core.write_u64(pwd + 48, dir);
            core.write_u64(pwd + 56, shell);
            core.write_u64(pwd + 64, 0);
            if x[4] != 0 {
                core.write_u64(x[4], pwd);
            }
            ret(gate, 0);
        }
        f::GETGRNAM_R | f::GETGRGID_R => {
            let grp = x[1];
            let name = core.data_alloc(8, 1);
            write_cstr(core, name, "staff", 8);
            core.write_u64(grp, name);
            core.write_u64(grp + 8, name);
            core.write_u64(grp + 16, 20);
            core.write_u64(grp + 24, 0);
            if x[4] != 0 {
                core.write_u64(x[4], grp);
            }
            ret(gate, 0);
        }
        f::MBRTWC => {
            let bytes = guest_bytes(core, x[1], x[2] as usize);
            if bytes.is_empty() {
                ret(gate, 0);
                return Ok(());
            }
            match std::str::from_utf8(&bytes) {
                Ok(text) => {
                    let c = text.chars().next().unwrap_or('\0');
                    if x[0] != 0 {
                        put_bytes(core, x[0], &(c as u32).to_le_bytes());
                    }
                    ret(gate, c.len_utf8() as u64);
                }
                Err(e) => {
                    let valid = e.valid_up_to();
                    if valid > 0 {
                        let text = std::str::from_utf8(&bytes[..valid]).unwrap();
                        let c = text.chars().next().unwrap();
                        if x[0] != 0 {
                            put_bytes(core, x[0], &(c as u32).to_le_bytes());
                        }
                        ret(gate, c.len_utf8() as u64);
                    } else if e.error_len().is_none() {
                        ret_i64(gate, -2);
                    } else {
                        ret_i64(gate, -1);
                    }
                }
            }
        }
        f::MBSTOWCS => {
            let text = read_cstr_lossy(core, x[1]);
            let mut count = 0usize;
            for c in text.chars() {
                if x[0] != 0 && count < x[2] as usize {
                    put_bytes(core, x[0] + (count as u64) * 4, &(c as u32).to_le_bytes());
                }
                count += 1;
            }
            if x[0] != 0 && count < x[2] as usize {
                put_bytes(core, x[0] + (count as u64) * 4, &0u32.to_le_bytes());
            }
            ret(gate, count as u64);
        }
        f::WCRTOMB => {
            let c = char::from_u32(x[1] as u32).unwrap_or('\0');
            let mut buf = [0u8; 4];
            let encoded = c.encode_utf8(&mut buf);
            put_bytes(core, x[0], encoded.as_bytes());
            ret(gate, encoded.len() as u64);
        }
        f::WCSTOMBS => {
            let mut text = String::new();
            let mut i = 0u64;
            loop {
                let b = guest_bytes(core, x[1] + i * 4, 4);
                if b.len() < 4 {
                    break;
                }
                let wc = u32::from_le_bytes(b.try_into().unwrap());
                if wc == 0 {
                    break;
                }
                text.push(char::from_u32(wc).unwrap_or('\u{fffd}'));
                i += 1;
            }
            if x[0] != 0 {
                write_cstr(core, x[0], &text, x[2] as usize);
            }
            ret(gate, text.len() as u64);
        }
        f::SETLOCALE => {
            let addr = core.data_alloc(16, 1);
            write_cstr(core, addr, "C", 16);
            ret(gate, addr);
        }
        f::USELOCALE => ret(gate, x[0]),
        f::NL_LANGINFO => {
            let value = if x[0] == 0 { "UTF-8" } else { "" };
            let addr = core.data_alloc(value.len() + 1, 1);
            write_cstr(core, addr, value, value.len() + 1);
            ret(gate, addr);
        }
        f::MASKRUNE => {
            let c = x[0] as u8 as char;
            let mask = x[1];
            let mut bits = 0u64;
            if c.is_ascii_alphabetic() {
                bits |= 0x0001;
            }
            if c.is_ascii_control() {
                bits |= 0x0002;
            }
            if c.is_ascii_digit() {
                bits |= 0x0004;
            }
            if c.is_ascii_graphic() {
                bits |= 0x0008;
            }
            if c.is_ascii_lowercase() {
                bits |= 0x0010;
            }
            if c.is_ascii_punctuation() {
                bits |= 0x0020;
            }
            if c.is_ascii_whitespace() {
                bits |= 0x0040;
            }
            if c.is_ascii_uppercase() {
                bits |= 0x0080;
            }
            if c.is_ascii_hexdigit() {
                bits |= 0x0100;
            }
            if c == ' ' {
                bits |= 0x0200;
            }
            ret(gate, bits & mask);
        }
        f::MB_CUR_MAX => ret(gate, 4),
        f::RANDOM_FN => {
            let mut state = cell.borrow_mut();
            ret(gate, (state.libsys.next_rand() >> 33) & 0x7fff_ffff);
        }
        f::DIV_FN => {
            let a = x[0] as i32 as i64;
            let b = x[1] as i32 as i64;
            if b == 0 {
                ret(gate, 0);
            } else {
                let q = (a / b) as u64 & 0xffff_ffff;
                let r = (a % b) as u64 & 0xffff_ffff;
                ret(gate, q | (r << 32));
            }
        }
        f::QOS_CLASS_SELF => ret(gate, 0x15),
        f::PTHREAD_GETUGID_NP => {
            if x[0] != 0 {
                put_bytes(core, x[0], &501u32.to_le_bytes());
            }
            if x[1] != 0 {
                put_bytes(core, x[1], &20u32.to_le_bytes());
            }
            ret(gate, 0);
        }
        f::VM_COPY => {
            let bytes = guest_bytes(core, x[1], x[2] as usize);
            put_bytes(core, x[3], &bytes);
            ret(gate, 0);
        }
        f::MALLOC_CREATE_ZONE => {
            ret(gate, core.data_alloc(8, 8));
        }
        f::MALLOC_ZONE_FROM_PTR => {
            ret(gate, core.data_slot(&[0x5au8; 8]));
        }
        f::STATFS => {
            let path = read_cstr_lossy(core, x[0]);
            let mut state = cell.borrow_mut();
            match state.libsys.resolve_path_checked(&path, true) {
                Ok((host, _)) => match std::fs::metadata(&host) {
                    Ok(_) => {
                        fill_statfs(core, x[1]);
                        ret(gate, 0);
                    }
                    Err(e) => fail(core, &mut state, gate, errno_of(&e)),
                },
                Err(e) => fail(core, &mut state, gate, e),
            }
        }
        f::FSTATFS => {
            fill_statfs(core, x[1]);
            ret(gate, 0);
        }
        f::UTIMES => ret(gate, 0),
        f::SETATTRLIST | f::FSETATTRLIST | f::SETATTRLISTAT => {
            let mut state = cell.borrow_mut();
            match setattrlist_guest(&mut state, core, index, &x) {
                Ok(()) => ret(gate, 0),
                Err(e) => fail(core, &mut state, gate, e),
            }
        }
        f::CF_EQUAL => {
            if x[0] == x[1] {
                ret(gate, 1);
                return Ok(());
            }
            let mut state = cell.borrow_mut();
            let a = state.nsstring_value_of(core, x[0]);
            let b = state.nsstring_value_of(core, x[1]);
            ret(gate, u64::from(a.is_some() && a == b));
        }
        f::CF_HASH => {
            let mut state = cell.borrow_mut();
            match state.nsstring_value_of(core, x[0]) {
                Some(text) => {
                    let mut hash = 0xcbf29ce484222325u64;
                    for byte in text.bytes() {
                        hash ^= byte as u64;
                        hash = hash.wrapping_mul(0x100000001b3);
                    }
                    ret(gate, hash);
                }
                None => ret(gate, x[0] >> 4),
            }
        }
        f::CG_TRANSFORM_EQUAL => {
            let a = guest_bytes(core, x[0], 48);
            let b = guest_bytes(core, x[1], 48);
            ret(gate, u64::from(a == b && a.len() == 48));
        }
        f::CG_COLORSPACE_CREATE_WITH_NAME => {
            ret(gate, core.data_alloc(8, 8));
        }
        f::CG_RETURN_ARG0 => ret(gate, x[0]),
        f::CG_ZERO => ret(gate, 0),
        f::CG_MAKE_WITH_DICT => {
            put_bytes(core, x[1], &[0u8; 32]);
            ret(gate, 0);
        }
        f::CXX_NEW => {
            let mut state = cell.borrow_mut();
            let addr = state.libsys.heap_alloc(core, x[0].max(1), 16);
            if addr == 0 {
                return Err(BridgeError::Dispatch("operator new: out of memory".into()));
            }
            ret(gate, addr);
        }
        f::CXX_NEW_ALIGN => {
            let mut state = cell.borrow_mut();
            let addr = state.libsys.heap_alloc(core, x[0].max(1), x[1].max(16));
            if addr == 0 {
                return Err(BridgeError::Dispatch("operator new: out of memory".into()));
            }
            ret(gate, addr);
        }
        f::CXX_DELETE => {
            let mut state = cell.borrow_mut();
            if x[0] != 0 {
                state.libsys.heap_free_block(x[0]);
            }
            ret(gate, 0);
        }
        f::CXX_STRING_APPEND_CSTR => {
            let src = read_cstr_lossy(core, x[1]);
            let mut state = cell.borrow_mut();
            let mut text = cxx_string_read(core, x[0]);
            text.push_str(&src);
            cxx_string_write(&mut state, core, x[0], &text);
            ret(gate, x[0]);
        }
        f::CXX_STRING_APPEND_CSTR_N => {
            let bytes = guest_bytes(core, x[1], x[2] as usize);
            let src = String::from_utf8_lossy(&bytes).to_string();
            let mut state = cell.borrow_mut();
            let mut text = cxx_string_read(core, x[0]);
            text.push_str(&src);
            cxx_string_write(&mut state, core, x[0], &text);
            ret(gate, x[0]);
        }
        f::CXX_STRING_APPEND_NC => {
            let mut state = cell.borrow_mut();
            let mut text = cxx_string_read(core, x[0]);
            for _ in 0..x[1] {
                text.push(x[2] as u8 as char);
            }
            cxx_string_write(&mut state, core, x[0], &text);
            ret(gate, x[0]);
        }
        f::CXX_STRING_ASSIGN_CSTR => {
            let src = read_cstr_lossy(core, x[1]);
            let mut state = cell.borrow_mut();
            cxx_string_write(&mut state, core, x[0], &src);
            ret(gate, x[0]);
        }
        f::CXX_STRING_INSERT_CSTR => {
            let src = read_cstr_lossy(core, x[2]);
            let mut state = cell.borrow_mut();
            let mut text = cxx_string_read(core, x[0]);
            let pos = (x[1] as usize).min(text.len());
            text.insert_str(pos, &src);
            cxx_string_write(&mut state, core, x[0], &text);
            ret(gate, x[0]);
        }
        f::CXX_STRING_INSERT_CSTR_N => {
            let bytes = guest_bytes(core, x[2], x[3] as usize);
            let src = String::from_utf8_lossy(&bytes).to_string();
            let mut state = cell.borrow_mut();
            let mut text = cxx_string_read(core, x[0]);
            let pos = (x[1] as usize).min(text.len());
            text.insert_str(pos, &src);
            cxx_string_write(&mut state, core, x[0], &text);
            ret(gate, x[0]);
        }
        f::CXX_STRING_RESIZE => {
            let mut state = cell.borrow_mut();
            let mut text = cxx_string_read(core, x[0]);
            let n = x[1] as usize;
            if text.len() > n {
                text.truncate(n);
            } else {
                while text.len() < n {
                    text.push(x[2] as u8 as char);
                }
            }
            cxx_string_write(&mut state, core, x[0], &text);
            ret(gate, 0);
        }
        f::CXX_STRING_RESERVE => {
            let mut state = cell.borrow_mut();
            let text = cxx_string_read(core, x[0]);
            if x[1] as usize > 22 && text.len() <= 22 {
                // Force long form so capacity is real.
                let mut forced = text.clone();
                while forced.len() <= 22 {
                    forced.push('\0');
                }
                cxx_string_write(&mut state, core, x[0], &forced);
                let trimmed = cxx_string_read(core, x[0]);
                let _ = trimmed;
                // Restore logical contents by rewriting size.
                let size_addr = x[0] + 8;
                core.write_u64(size_addr, text.len() as u64);
            }
            ret(gate, 0);
        }
        f::CXX_STRING_PUSH_BACK => {
            let mut state = cell.borrow_mut();
            let mut text = cxx_string_read(core, x[0]);
            text.push(x[1] as u8 as char);
            cxx_string_write(&mut state, core, x[0], &text);
            ret(gate, 0);
        }
        f::CXX_STRING_ASSIGN => {
            let text = cxx_string_read(core, x[1]);
            let mut state = cell.borrow_mut();
            cxx_string_write(&mut state, core, x[0], &text);
            ret(gate, x[0]);
        }
        f::CXX_STRING_PLUS => {
            let left = read_cstr_lossy(core, x[0]);
            let right = cxx_string_read(core, x[1]);
            let mut state = cell.borrow_mut();
            cxx_string_write(&mut state, core, x[8], &format!("{left}{right}"));
            ret(gate, x[8]);
        }
        f::CXX_STRING_CTOR_CSTR => {
            let src = read_cstr_lossy(core, x[1]);
            let mut state = cell.borrow_mut();
            cxx_string_write(&mut state, core, x[0], &src);
            ret(gate, x[0]);
        }
        f::CXX_MUTEX_LOCK => {
            let mut state = cell.borrow_mut();
            *state.libsys.mutex_counts.entry(x[0]).or_insert(0) += 1;
            ret(gate, 0);
        }
        f::CXX_MUTEX_UNLOCK => {
            let mut state = cell.borrow_mut();
            let count = state.libsys.mutex_counts.entry(x[0]).or_insert(0);
            *count = count.saturating_sub(1);
            ret(gate, 0);
        }
        f::CXX_COND_WAIT => ret(gate, 0),
        f::CXX_HARDWARE_CONCURRENCY => ret(gate, 4),
        f::CXX_TO_STRING => {
            let text = (x[0] as i64).to_string();
            let mut state = cell.borrow_mut();
            cxx_string_write(&mut state, core, x[8], &text);
            ret(gate, x[8]);
        }
        f::CXX_CALL_ONCE => {
            let flag = core.read_u64(x[0]).unwrap_or(0);
            if flag == 0 {
                core.call_guest_fn(x[2], &[x[1]], &[])?;
                core.write_u64(x[0], 1);
            }
            ret(gate, 0);
        }
        f::CXX_NEXT_PRIME => {
            let mut n = x[0].max(2);
            loop {
                let mut prime = true;
                let mut d = 2u64;
                while d * d <= n {
                    if n % d == 0 {
                        prime = false;
                        break;
                    }
                    d += 1;
                }
                if prime {
                    break;
                }
                n += 1;
            }
            ret(gate, n);
        }
        f::CXX_EXCEPTION_CTOR => {
            let msg = read_cstr_lossy(core, x[1]);
            let vtable = core.data_alloc(64, 8);
            core.write_u64(x[0], vtable + 16);
            let mut state = cell.borrow_mut();
            cxx_string_write(&mut state, core, x[0] + 8, &msg);
            ret(gate, x[0]);
        }
        f::CXA_ALLOCATE_EXCEPTION => {
            let mut state = cell.borrow_mut();
            let addr = state.libsys.heap_alloc(core, x[0] + 128, 16);
            ret(gate, if addr == 0 { 0 } else { addr + 128 });
        }
        f::CXA_FREE_EXCEPTION => {
            let mut state = cell.borrow_mut();
            if x[0] >= 128 {
                state.libsys.heap_free_block(x[0] - 128);
            }
            ret(gate, 0);
        }
        f::CXA_BEGIN_CATCH => ret(gate, x[0]),
        f::CXA_END_CATCH => ret(gate, 0),
        f::CXA_DEMANGLE => {
            if x[3] != 0 {
                put_bytes(core, x[3], &(-2i32).to_le_bytes());
            }
            ret(gate, 0);
        }
        f::DYNAMIC_CAST => {
            let (class_ap, si_ap, vmi_ap) = {
                let mut state = cell.borrow_mut();
                state.libsys.cxx_typeinfo_address_points(core)
            };
            let result =
                dynamic_cast(core, x[0], x[1], x[2], x[3] as i64, class_ap, si_ap, vmi_ap);
            ret(gate, result);
        }
        f::GXX_PERSONALITY => ret(gate, 8),
        f::TERMINATE => {
            return Err(BridgeError::Dispatch("guest std::terminate".into()));
        }
        f::DIVTI3 | f::MODTI3 | f::UDIVTI3 | f::UMODTI3 => {
            let a = (x[0] as u128) | ((x[1] as u128) << 64);
            let b = (x[2] as u128) | ((x[3] as u128) << 64);
            let result = if b == 0 {
                0
            } else if index == f::UDIVTI3 {
                a / b
            } else if index == f::UMODTI3 {
                a % b
            } else {
                let sa = a as i128;
                let sb = b as i128;
                if index == f::DIVTI3 {
                    (sa / sb) as u128
                } else {
                    (sa % sb) as u128
                }
            };
            gate.x[0] = result as u64;
            gate.x[1] = (result >> 64) as u64;
        }
        f::WHAT_FN => {
            let addr = core.data_alloc(16, 1);
            write_cstr(core, addr, "std::exception", 16);
            ret(gate, addr);
        }
        f::SWIFT_ONCE => {
            // swift_once(token, init): token 0 = not run,
            // -1 = complete.
            let token = core.read_u64(x[0]).unwrap_or(0);
            if token == 0 {
                core.call_guest_fn(x[1], &[], &[])?;
                core.write_u64(x[0], u64::MAX);
            }
            ret(gate, 0);
        }
        _ => ret(gate, 0),
    }
    Ok(())
}

fn sscanf_into(core: &mut BridgeCore, input: &str, format: &str, va: &mut VaCursor) -> i64 {
    let input_bytes = input.as_bytes();
    let mut pos = 0usize;
    let mut assigned = 0i64;
    let mut chars = format.chars().peekable();
    let skip_ws = |pos: &mut usize| {
        while *pos < input_bytes.len() && (input_bytes[*pos] as char).is_whitespace() {
            *pos += 1;
        }
    };
    while let Some(c) = chars.next() {
        if c.is_whitespace() {
            skip_ws(&mut pos);
            continue;
        }
        if c != '%' {
            if pos < input_bytes.len() && input_bytes[pos] as char == c {
                pos += 1;
            } else {
                break;
            }
            continue;
        }
        let mut suppress = false;
        if chars.peek() == Some(&'*') {
            suppress = true;
            chars.next();
        }
        let mut width: usize = usize::MAX;
        let mut width_text = String::new();
        while let Some(&d) = chars.peek() {
            if d.is_ascii_digit() {
                width_text.push(d);
                chars.next();
            } else {
                break;
            }
        }
        if !width_text.is_empty() {
            width = width_text.parse().unwrap_or(usize::MAX);
        }
        let mut long = 0u32;
        while let Some(&l) = chars.peek() {
            if l == 'l' || l == 'h' {
                if l == 'l' {
                    long += 1;
                }
                chars.next();
            } else {
                break;
            }
        }
        let conv = match chars.next() {
            Some(c) => c,
            None => break,
        };
        match conv {
            '%' => {
                if pos < input_bytes.len() && input_bytes[pos] == b'%' {
                    pos += 1;
                } else {
                    break;
                }
            }
            'n' => {
                let addr = va.next_u64(core);
                if addr != 0 {
                    put_bytes(core, addr, &(pos as i32).to_le_bytes());
                }
            }
            'c' => {
                let n = if width == usize::MAX { 1 } else { width };
                if pos >= input_bytes.len() {
                    break;
                }
                let take = n.min(input_bytes.len() - pos);
                if !suppress {
                    let addr = va.next_u64(core);
                    put_bytes(core, addr, &input_bytes[pos..pos + take]);
                    assigned += 1;
                }
                pos += take;
            }
            's' => {
                skip_ws(&mut pos);
                let start = pos;
                while pos < input_bytes.len()
                    && !(input_bytes[pos] as char).is_whitespace()
                    && pos - start < width
                {
                    pos += 1;
                }
                if pos == start {
                    break;
                }
                if !suppress {
                    let addr = va.next_u64(core);
                    let text = String::from_utf8_lossy(&input_bytes[start..pos]).to_string();
                    write_cstr(core, addr, &text, text.len() + 1);
                    assigned += 1;
                }
            }
            'd' | 'i' | 'u' | 'x' | 'X' | 'o' => {
                skip_ws(&mut pos);
                let slice = &input[pos.min(input.len())..];
                let base = match conv {
                    'x' | 'X' => 16,
                    'o' => 8,
                    'i' => 0,
                    _ => 10,
                };
                let (value, consumed, any) = parse_int_prefix(slice, base);
                if !any {
                    break;
                }
                pos += consumed.min(width);
                if !suppress {
                    let addr = va.next_u64(core);
                    if long >= 2 {
                        put_bytes(core, addr, &(value as i64).to_le_bytes());
                    } else if long == 1 {
                        put_bytes(core, addr, &(value as i64).to_le_bytes());
                    } else {
                        put_bytes(core, addr, &(value as i32).to_le_bytes());
                    }
                    assigned += 1;
                }
            }
            'f' | 'e' | 'E' | 'g' | 'G' | 'a' => {
                skip_ws(&mut pos);
                let slice = &input[pos.min(input.len())..];
                let (value, consumed) = parse_float_prefix(slice);
                if consumed == 0 {
                    break;
                }
                pos += consumed;
                if !suppress {
                    let addr = va.next_u64(core);
                    if long >= 1 {
                        put_bytes(core, addr, &value.to_le_bytes());
                    } else {
                        put_bytes(core, addr, &(value as f32).to_le_bytes());
                    }
                    assigned += 1;
                }
            }
            'p' => {
                skip_ws(&mut pos);
                let slice = &input[pos.min(input.len())..];
                let (value, consumed, any) = parse_int_prefix(slice, 0);
                if !any {
                    break;
                }
                pos += consumed;
                if !suppress {
                    let addr = va.next_u64(core);
                    core.write_u64(addr, value as u64);
                    assigned += 1;
                }
            }
            _ => break,
        }
    }
    if assigned == 0 && pos == 0 {
        -1
    } else {
        assigned
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pipe2_dup3_indices_clear_of_bridges_and_math() {
        // call_c_fn checks the bridge gates before the
        // libSystem range, and call_libsys_fn checks the
        // math range before its match: a libsys index on
        // either would dispatch to the wrong handler.
        for index in [libsys_fn::PIPE2, libsys_fn::DUP3] {
            assert!(
                (libsys_fn::FIRST..=libsys_fn::LAST).contains(&index),
                "index {index} inside the libSystem range"
            );
            assert!(
                !(libsys_fn::MATH_BASE..libsys_fn::MATH_BASE + 160).contains(&index),
                "index {index} outside the math kinds"
            );
            for bridge in [
                crate::guest_xpc::XPC_BRIDGE,
                crate::guest_nib::NIB_BRIDGE,
                crate::guest_media::MEDIA_BRIDGE,
                crate::guest_metal::METAL_BRIDGE,
                crate::guest_uikit::guest_fn::GESTURE_BRIDGE,
            ] {
                assert_ne!(index, bridge, "index {index} is a bridge gate");
            }
        }
        assert_eq!(libsys_fn_for_symbol("_pipe2"), Some(libsys_fn::PIPE2));
        assert_eq!(libsys_fn_for_symbol("_dup3"), Some(libsys_fn::DUP3));
    }

    fn write_cstr(core: &mut BridgeCore, text: &str) -> u64 {
        let addr = core.data_alloc(text.len() + 1, 1);
        core.write_bytes(addr, text.as_bytes()).unwrap();
        core.write_bytes(addr + text.len() as u64, &[0]).unwrap();
        addr
    }

    fn make_typeinfo(core: &mut BridgeCore, vptr: u64, name: &str, base: u64) -> u64 {
        let ti = core.data_alloc(24, 8);
        core.write_u64(ti, vptr);
        let n = write_cstr(core, name);
        core.write_u64(ti + 8, n);
        core.write_u64(ti + 16, base);
        ti
    }

    fn make_vmi_typeinfo(
        core: &mut BridgeCore,
        vptr: u64,
        name: &str,
        bases: &[(u64, i64)],
    ) -> u64 {
        let ti = core.data_alloc(24 + bases.len() * 16, 8);
        core.write_u64(ti, vptr);
        let n = write_cstr(core, name);
        core.write_u64(ti + 8, n);
        core.write_u64(ti + 16, (bases.len() as u64) << 32);
        for (i, (base, of)) in bases.iter().enumerate() {
            let e = ti + 24 + (i as u64) * 16;
            core.write_u64(e, *base);
            core.write_u64(e + 8, *of as u64);
        }
        ti
    }

    fn make_vtable(core: &mut BridgeCore, rtti: u64, offset_to_top: i64) -> u64 {
        let base = core.data_alloc(64, 8);
        core.write_u64(base, offset_to_top as u64);
        core.write_u64(base + 8, rtti);
        base + 16
    }

    fn make_object(core: &mut BridgeCore, vptr: u64) -> u64 {
        let obj = core.data_alloc(64, 8);
        core.write_u64(obj, vptr);
        obj
    }

    /// The guest synchronization fast stubs in
    /// objc-runtime test the guest control word before
    /// trapping. Their index table and done values must
    /// match these handlers exactly; this test pins both.
    /// Done-state calls use a null initializer: the done
    /// path must return without entering guest code.
    #[test]
    fn once_fastpath_encodings_match_host_handlers() {
        use objc_runtime::direct::once_fastpath as fp;
        assert_eq!(libsys_fn::CXA_GUARD_ACQUIRE as u64, fp::CXA_GUARD_ACQUIRE);
        assert_eq!(libsys_fn::PTHREAD_ONCE as u64, fp::PTHREAD_ONCE);
        assert_eq!(libsys_fn::DISPATCH_ONCE_F as u64, fp::DISPATCH_ONCE_F);
        assert_eq!(libsys_fn::CXX_CALL_ONCE as u64, fp::CXX_CALL_ONCE);
        assert_eq!(libsys_fn::SWIFT_ONCE as u64, fp::SWIFT_ONCE);

        let mut core = BridgeCore::new().unwrap();
        let cell = Rc::new(RefCell::new(HleState::new()));
        let mut call = |core: &mut BridgeCore, index: u32, x: [u64; 9]| {
            let mut gate = DirectGate {
                kind: objc_runtime::direct::kind::C_FN,
                index: index as u64,
                x,
                _pad: 0,
                v: [0; 8],
                sp: 0,
                lr: 0,
            };
            let result = call_libsys_fn(&cell, core, index, &mut gate);
            (result, gate.x[0])
        };

        // Guard: byte 0 -> acquire returns 1 and sets the
        // byte; byte nonzero -> returns 0. Abort clears,
        // release sets. The fast stub tests byte != 0.
        let guard = core.data_alloc(8, 8);
        let (r, ret) = call(&mut core, libsys_fn::CXA_GUARD_ACQUIRE, [guard, 0, 0, 0, 0, 0, 0, 0, 0]);
        r.unwrap();
        assert_eq!(ret, 1);
        assert_eq!(core.read_bytes(guard, 1).unwrap(), vec![1u8]);
        let (r, ret) = call(&mut core, libsys_fn::CXA_GUARD_ACQUIRE, [guard, 0, 0, 0, 0, 0, 0, 0, 0]);
        r.unwrap();
        assert_eq!(ret, 0, "nonzero guard byte is the done state");
        let (r, _) = call(&mut core, libsys_fn::CXA_GUARD_ABORT, [guard, 0, 0, 0, 0, 0, 0, 0, 0]);
        r.unwrap();
        assert_eq!(core.read_bytes(guard, 1).unwrap(), vec![0u8]);
        let (r, ret) = call(&mut core, libsys_fn::CXA_GUARD_ACQUIRE, [guard, 0, 0, 0, 0, 0, 0, 0, 0]);
        r.unwrap();
        assert_eq!(ret, 1, "post-abort acquire re-enters initialization");
        let (r, _) = call(&mut core, libsys_fn::CXA_GUARD_RELEASE, [guard, 0, 0, 0, 0, 0, 0, 0, 0]);
        r.unwrap();
        assert_eq!(core.read_bytes(guard, 1).unwrap(), vec![1u8]);

        // pthread_once: the host sets and the guest word 1
        // mark completion. The first call tries to enter
        // the (null) initializer and fails, but the handler
        // still records done and writes 1, the value the
        // fast stub tests; the second call returns cleanly.
        let pred = core.data_alloc(16, 8);
        let _ = call(&mut core, libsys_fn::PTHREAD_ONCE, [pred, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(core.read_u64(pred).unwrap(), 1, "host writes 1 when done");
        let (r, ret) = call(&mut core, libsys_fn::PTHREAD_ONCE, [pred, 0, 0, 0, 0, 0, 0, 0, 0]);
        r.unwrap();
        assert_eq!(ret, 0);

        // dispatch_once_f: done word is -1.
        let dispatch_pred = core.data_alloc(8, 8);
        core.write_u64(dispatch_pred, u64::MAX);
        let (r, ret) = call(
            &mut core,
            libsys_fn::DISPATCH_ONCE_F,
            [dispatch_pred, 0, 0, 0, 0, 0, 0, 0, 0],
        );
        r.unwrap();
        assert_eq!(ret, 0, "predicate -1 returns without running the fn");
        core.write_u64(dispatch_pred, 0);
        let (r, _) = call(
            &mut core,
            libsys_fn::DISPATCH_ONCE_F,
            [dispatch_pred, 0, 0, 0, 0, 0, 0, 0, 0],
        );
        assert!(r.is_err(), "predicate 0 takes the initializer path");

        // __call_once: done flag is nonzero (host writes 1).
        let flag = core.data_alloc(8, 8);
        core.write_u64(flag, 1);
        let (r, ret) = call(&mut core, libsys_fn::CXX_CALL_ONCE, [flag, 0, 0, 0, 0, 0, 0, 0, 0]);
        r.unwrap();
        assert_eq!(ret, 0);
        core.write_u64(flag, 0);
        let (r, _) = call(&mut core, libsys_fn::CXX_CALL_ONCE, [flag, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert!(r.is_err(), "flag 0 takes the initializer path");

        // swift_once: done token is -1; token 0 runs the fn.
        let token = core.data_alloc(8, 8);
        core.write_u64(token, u64::MAX);
        let (r, ret) = call(&mut core, libsys_fn::SWIFT_ONCE, [token, 0, 0, 0, 0, 0, 0, 0, 0]);
        r.unwrap();
        assert_eq!(ret, 0, "token -1 returns without running the fn");
        core.write_u64(token, 0);
        let (r, _) = call(&mut core, libsys_fn::SWIFT_ONCE, [token, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert!(r.is_err(), "token 0 takes the initializer path");
    }

    #[test]
    fn mach_timebase_is_24mhz() {
        let clock = MachClock::new();
        assert_eq!(clock.timebase(), (125, 3));
        // 125/3 ns per tick at 24 MHz is exactly 1 s.
        assert_eq!(mach_ns_from_ticks(MACH_TICKS_PER_SECOND), 1_000_000_000);
        assert_eq!(mach_ticks_from_ns(1_000_000_000), MACH_TICKS_PER_SECOND);
        // The pre-slice 1/1 timebase misconverts the
        // hardcoded 24 MHz constant by 41.67x; one second
        // of ticks must read as one second both ways.
        let ticks = mach_ticks_from_ns(1_000_000_000);
        assert_eq!(ticks as f64 / 24_000_000.0, 1.0);
        assert_eq!(mach_ns_from_ticks(ticks) as f64 / 1e9, 1.0);
    }

    #[test]
    fn mach_clock_virtual_advance_moves_ticks_at_24mhz() {
        let clock = MachClock::new();
        let before = clock.ticks();
        clock.advance_virtual_ns(250_000_000);
        let after = clock.ticks();
        let delta = after - before;
        // 250 ms at 24 MHz is 6,000,000 ticks; the real
        // elapsed between the two reads only adds.
        assert!(delta >= 6_000_000, "delta {delta}");
        assert!(delta <= 6_000_000 + 240_000, "delta {delta}");
    }

    #[test]
    fn mach_clock_is_monotonic_and_guarded() {
        let clock = MachClock::new();
        let mut last = clock.ticks();
        for _ in 0..10_000 {
            let now = clock.ticks();
            assert!(now >= last, "ticks went backwards {last} -> {now}");
            last = now;
        }
        // Guard: a raw reading below the last handed-out
        // value never surfaces.
        clock.last_ns.set(u64::MAX / 2);
        assert!(clock.elapsed_ns() >= u64::MAX / 2);
    }

    #[test]
    fn mach_clock_media_and_monotonic_agree() {
        let clock = MachClock::new();
        clock.advance_virtual_ns(1_500_000_000);
        let media = clock.media_time_secs();
        let (sec, nsec) = clock.monotonic_timespec();
        let mono = sec as f64 + nsec as f64 / 1e9;
        // Same elapsed source: agreement to one tick
        // (41.67 ns) plus the gap between the two calls.
        assert!((media - mono).abs() < 0.01, "media {media} mono {mono}");
        // Tick truncation can land media exactly on the
        // 1.5 s advance.
        assert!(media >= 1.5, "media {media}");
    }

    #[test]
    fn ca_async_off_env_set_on_cpu_fallback() {
        let libsys = LibSysState::with_guest_env(metal_compat::EffectiveDriver::CpuFallback, None);
        assert_eq!(
            libsys.env_value(metal_compat::CA_DISABLE_ASYNCHRONOUS),
            Some("1")
        );
    }

    #[test]
    fn ca_async_off_env_absent_on_gpu_verdict() {
        for driver in [
            metal_compat::EffectiveDriver::System,
            metal_compat::EffectiveDriver::Turnip,
        ] {
            let libsys = LibSysState::with_guest_env(driver, None);
            assert_eq!(
                libsys.env_value(metal_compat::CA_DISABLE_ASYNCHRONOUS),
                None
            );
        }
    }

    #[test]
    fn ca_async_off_env_override_zero_wins_on_cpu_path() {
        let libsys =
            LibSysState::with_guest_env(metal_compat::EffectiveDriver::CpuFallback, Some("0"));
        assert_eq!(
            libsys.env_value(metal_compat::CA_DISABLE_ASYNCHRONOUS),
            Some("0")
        );
    }

    #[test]
    fn ca_async_off_env_override_one_wins_on_gpu_path() {
        for driver in [
            metal_compat::EffectiveDriver::System,
            metal_compat::EffectiveDriver::Turnip,
        ] {
            let libsys = LibSysState::with_guest_env(driver, Some("1"));
            assert_eq!(
                libsys.env_value(metal_compat::CA_DISABLE_ASYNCHRONOUS),
                Some("1")
            );
        }
    }

    #[test]
    fn ca_async_off_reaches_guest_environ_on_cpu_path() {
        let mut core = BridgeCore::new().unwrap();
        let mut libsys =
            LibSysState::with_guest_env(metal_compat::EffectiveDriver::CpuFallback, None);
        let slot = libsys.ensure_environ(&mut core);
        let array = core.read_u64(slot).unwrap();
        let mut entries = Vec::new();
        for i in 0..64u64 {
            let addr = core.read_u64(array + i * 8).unwrap();
            if addr == 0 {
                break;
            }
            entries.push(read_cstr_lossy(&core, addr));
        }
        assert!(entries.iter().any(|e| e == "CA_DISABLE_ASYNCHRONOUS=1"));
    }

    #[test]
    fn dotdot_lookup_table_against_sandbox() {
        let root = std::env::temp_dir().join(format!("dotdot-libsys-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for dir in ["dir/sub", "other/dir"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        std::fs::write(root.join("dir/file"), b"dir").unwrap();
        std::fs::write(root.join("file"), b"root").unwrap();
        std::fs::write(root.join("other/file"), b"other").unwrap();
        std::os::unix::fs::symlink("/other/dir", root.join("link")).unwrap();
        let mut libsys = LibSysState::new();
        libsys.sandbox_dir = Some(root.clone());
        let ok = |libsys: &mut LibSysState, path: &str| {
            libsys.resolve_path_checked(path, true).map(|(host, _)| {
                host.strip_prefix(&root)
                    .unwrap()
                    .to_string_lossy()
                    .to_string()
            })
        };
        assert_eq!(ok(&mut libsys, "/dir/file/.."), Err(ENOTDIR));
        assert_eq!(ok(&mut libsys, "/file/."), Err(ENOTDIR));
        assert_eq!(ok(&mut libsys, "/missing/../dir"), Err(ENOENT));
        assert_eq!(ok(&mut libsys, "/dir/sub/../file").unwrap(), "dir/file");
        assert_eq!(ok(&mut libsys, "/dir/.").unwrap(), "dir");
        // The symlink's parent wins over the lexical parent.
        assert_eq!(ok(&mut libsys, "/link/../file").unwrap(), "other/file");
        assert_eq!(ok(&mut libsys, "/link").unwrap(), "other/dir");
        // `..` at the sandbox root stays inside the sandbox.
        assert_eq!(ok(&mut libsys, "/../file").unwrap(), "file");
        assert_eq!(ok(&mut libsys, "/../../other/file").unwrap(), "other/file");
        // lstat shape: the final symlink stands.
        let (host, _) = libsys.resolve_path_checked("/link", false).unwrap();
        assert_eq!(host, root.join("link"));
        // Escape attempts stay inside the sandbox: a symlink
        // naming a host file outside the root resolves as a
        // guest path under the root, and a relative symlink
        // climbing past the root clamps at the root.
        let outside = std::env::temp_dir().join(format!("dotdot-outside-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&outside);
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret"), b"SECRET").unwrap();
        std::os::unix::fs::symlink(outside.join("secret"), root.join("escape")).unwrap();
        std::os::unix::fs::symlink(
            format!("../../{}", outside.file_name().unwrap().to_string_lossy()),
            root.join("relescape"),
        )
        .unwrap();
        // The host-absolute target names a guest path under
        // the root; its missing intermediates are ENOENT.
        // Either way the outside file is never reached.
        match libsys.resolve_path_checked("/escape", true) {
            Ok((host, _)) => {
                assert!(host.starts_with(&root), "escape stays in sandbox: {host:?}");
                assert_ne!(std::fs::read(&host).ok().as_deref(), Some(b"SECRET".as_slice()));
            }
            Err(e) => assert_eq!(e, ENOENT),
        }
        assert_eq!(ok(&mut libsys, "/relescape/secret"), Err(ENOENT));
        let _ = std::fs::remove_dir_all(&outside);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn cxx_vtable_symbol_is_stable_per_kind() {
        let mut core = BridgeCore::new().unwrap();
        let mut libsys = LibSysState::new();
        let a = libsys.cxx_vtable(&mut core, CxxVtableKind::SiTypeInfo);
        let b = libsys.cxx_vtable(&mut core, CxxVtableKind::SiTypeInfo);
        assert_eq!(a, b);
        let c = libsys.cxx_vtable(&mut core, CxxVtableKind::VmiTypeInfo);
        assert_ne!(a, c);
    }

    #[test]
    fn dynamic_cast_fails_for_derived_during_base_construction() {
        let mut core = BridgeCore::new().unwrap();
        let mut libsys = LibSysState::new();
        let (class_ap, si_ap, vmi_ap) = libsys.cxx_typeinfo_address_points(&mut core);
        let uobject = make_typeinfo(&mut core, class_ap, "N3icu7UObjectE", 0);
        let calendar = make_typeinfo(&mut core, si_ap, "N3icu8CalendarE", uobject);
        let gregorian = make_typeinfo(&mut core, si_ap, "N3icu17GregorianCalendarE", calendar);
        let buddhist = make_typeinfo(&mut core, si_ap, "N3icu16BuddhistCalendarE", gregorian);
        let construction_vptr = make_vtable(&mut core, calendar, 0);
        let obj = make_object(&mut core, construction_vptr);
        assert_eq!(
            dynamic_cast(&core, obj, calendar, gregorian, -1, class_ap, si_ap, vmi_ap),
            0
        );
        let greg_vptr = make_vtable(&mut core, gregorian, 0);
        core.write_u64(obj, greg_vptr);
        assert_eq!(
            dynamic_cast(&core, obj, calendar, gregorian, -1, class_ap, si_ap, vmi_ap),
            obj
        );
        assert_eq!(
            dynamic_cast(&core, obj, gregorian, calendar, -1, class_ap, si_ap, vmi_ap),
            obj
        );
        assert_eq!(
            dynamic_cast(&core, obj, gregorian, buddhist, -1, class_ap, si_ap, vmi_ap),
            0
        );
        assert_eq!(
            dynamic_cast(&core, 0, calendar, gregorian, -1, class_ap, si_ap, vmi_ap),
            0
        );
    }

    #[test]
    fn dynamic_cast_cross_cast_multiple_inheritance() {
        let mut core = BridgeCore::new().unwrap();
        let mut libsys = LibSysState::new();
        let (class_ap, si_ap, vmi_ap) = libsys.cxx_typeinfo_address_points(&mut core);
        let a = make_typeinfo(&mut core, class_ap, "1A", 0);
        let b = make_typeinfo(&mut core, class_ap, "1B", 0);
        let d = make_vmi_typeinfo(&mut core, vmi_ap, "1D", &[(a, 2), (b, (16 << 8) | 2)]);
        let primary = make_vtable(&mut core, d, 0);
        let secondary = make_vtable(&mut core, d, -16);
        let obj = make_object(&mut core, primary);
        core.write_u64(obj + 16, secondary);
        assert_eq!(
            dynamic_cast(&core, obj + 16, b, a, -1, class_ap, si_ap, vmi_ap),
            obj
        );
        assert_eq!(
            dynamic_cast(&core, obj, d, b, -1, class_ap, si_ap, vmi_ap),
            obj + 16
        );
        assert_eq!(
            dynamic_cast(&core, obj + 16, b, d, -1, class_ap, si_ap, vmi_ap),
            obj
        );
    }
}
