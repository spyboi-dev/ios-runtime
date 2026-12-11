//! Guest virtual address space manager.
//!
//! Milestone 2: the address space is a host-side model. Mappings are
//! validated and recorded, file bytes are copied into a backing store, and
//! protections are enforced in the model. This is not a real `mmap` of
//! guest memory: on this x86_64 host there is no ARM64 guest address space
//! to map into, and on an ARM64 Android device the real mapping step is
//! still to be wired to the NDK `mmap`/`mprotect` calls. Nothing here
//! executes guest code.

use macho_parser::Segment;
use std::cell::RefCell;
use std::fmt;
use std::rc::Rc;

pub mod pac;
pub mod round2;
pub mod round3;
pub mod round4;
pub mod round5;
pub mod round6;
pub mod round7;
pub mod round8;
pub mod round9;
pub mod round10;
pub mod round11;
pub mod round12;
pub mod round13;
pub mod round14;
pub mod round15;
pub mod teardown_timing;

pub const PROT_READ: u32 = 0x1;
pub const PROT_WRITE: u32 = 0x2;
pub const PROT_EXEC: u32 = 0x4;
pub const PROT_NONE: u32 = 0x0;

/// Darwin `madvise` advice values (`sys/mman.h`).
pub const MADV_NORMAL: u32 = 0;
pub const MADV_RANDOM: u32 = 1;
pub const MADV_SEQUENTIAL: u32 = 2;
pub const MADV_WILLNEED: u32 = 3;
pub const MADV_DONTNEED: u32 = 4;
pub const MADV_FREE: u32 = 5;
pub const MADV_ZERO_WIRED_PAGES: u32 = 6;
pub const MADV_FREE_REUSABLE: u32 = 7;
pub const MADV_FREE_REUSE: u32 = 8;
pub const MADV_CAN_REUSE: u32 = 9;

/// `mmap` flag bits. The Darwin bits are from `sys/mman.h`;
/// the Linux-only bits carry the Linux values and are accepted
/// here so code ported from Linux maps the same way, with the
/// behaviour each one documents below.
pub const MAP_SHARED: u32 = 0x0001;
pub const MAP_PRIVATE: u32 = 0x0002;
pub const MAP_FIXED: u32 = 0x0010;
pub const MAP_NORESERVE: u32 = 0x0040;
pub const MAP_ANON: u32 = 0x1000;
pub const MAP_32BIT: u32 = 0x8000;
/// Linux-only: map only when nothing is mapped there, fail
/// with `Overlap` instead of replacing. The constant itself
/// lives below as `MAP_FIXED_NOREPLACE: i32` (shared with the
/// libc `mmap` calls); it reads as `u32` here.
pub const MAP_FIXED_NOREPLACE_U32: u32 = MAP_FIXED_NOREPLACE as u32;
/// Linux-only: lock the pages at map time.
pub const MAP_LOCKED: u32 = 0x2000;
/// Linux-only: populate page tables at map time. This bit is
/// 0x8000, the same bit as Darwin `MAP_32BIT`: on a Darwin
/// guest the bit means 32-bit, and populate is not a separate
/// flag. Both fields of `MmapFlags` read it.
pub const MAP_POPULATE: u32 = 0x8000;
/// Linux-only: grow the mapping down on a fault.
pub const MAP_GROWSDOWN: u32 = 0x0100;
/// Linux-only: huge pages.
pub const MAP_HUGETLB: u32 = 0x04_0000;
/// Linux-only: the mapping holds a thread stack.
pub const MAP_STACK: u32 = 0x02_0000;

/// `mlockall` flags (`sys/mman.h`, the same on Darwin and Linux).
pub const MCL_CURRENT: i32 = 0x0001;
pub const MCL_FUTURE: i32 = 0x0002;

/// `mremap` flags (Linux values; Darwin has no `mremap`
/// syscall, this operation exists for the address-space model).
pub const MREMAP_MAYMOVE: u32 = 1;
pub const MREMAP_FIXED: u32 = 2;

/// A parsed `mmap` flags word. `populate` and `is_32bit` read
/// the same 0x8000 bit: on Darwin it is `MAP_32BIT`, on Linux
/// it is `MAP_POPULATE`, so the two fields always agree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MmapFlags {
    pub shared: bool,
    pub fixed: bool,
    pub fixed_noreplace: bool,
    pub anon: bool,
    pub noreserve: bool,
    pub locked: bool,
    pub populate: bool,
    pub growsdown: bool,
    pub hugetlb: bool,
    pub is_32bit: bool,
    pub stack: bool,
}

const KNOWN_MMAP_FLAGS: u32 = MAP_SHARED
    | MAP_PRIVATE
    | MAP_FIXED
    | MAP_NORESERVE
    | MAP_ANON
    | MAP_32BIT
    | MAP_FIXED_NOREPLACE_U32
    | MAP_LOCKED
    | MAP_GROWSDOWN
    | MAP_HUGETLB
    | MAP_STACK;

/// Parse an `mmap` flags word. Exactly one of `MAP_SHARED` and
/// `MAP_PRIVATE` must be set, `MAP_FIXED` and
/// `MAP_FIXED_NOREPLACE` conflict, and any bit outside the
/// known set is rejected.
pub fn parse_mmap_flags(flags: u32) -> Result<MmapFlags, MemoryError> {
    if flags & !KNOWN_MMAP_FLAGS != 0 {
        return Err(MemoryError::InvalidFlags(flags));
    }
    let shared = flags & MAP_SHARED != 0;
    let private = flags & MAP_PRIVATE != 0;
    if shared == private {
        return Err(MemoryError::InvalidFlags(flags));
    }
    let fixed = flags & MAP_FIXED != 0;
    let fixed_noreplace = flags & MAP_FIXED_NOREPLACE_U32 != 0;
    if fixed && fixed_noreplace {
        return Err(MemoryError::InvalidFlags(flags));
    }
    let bit_32 = flags & MAP_32BIT != 0;
    Ok(MmapFlags {
        shared,
        fixed,
        fixed_noreplace,
        anon: flags & MAP_ANON != 0,
        noreserve: flags & MAP_NORESERVE != 0,
        locked: flags & MAP_LOCKED != 0,
        populate: bit_32,
        growsdown: flags & MAP_GROWSDOWN != 0,
        hugetlb: flags & MAP_HUGETLB != 0,
        is_32bit: bit_32,
        stack: flags & MAP_STACK != 0,
    })
}

/// Granularity of the guest address-space model (`GuestMemory`
/// mappings, guard pages, model slide checks). This is a model
/// constant, not a host constant: host mapping operations must
/// never round to it. Host rounding uses [`host_granule`].
pub const PAGE_SIZE: u64 = 0x1000;

/// Guest-visible page size: the value reported to guest code
/// (`vm_page_size`, `getpagesize`, sysctl) and the alignment
/// dyld requires of image slides. Guest semantics only; it
/// governs no host call.
pub const GUEST_PAGE_SIZE: u64 = 16384;

/// Host granule used when `sysconf(_SC_PAGESIZE)` fails or
/// returns a value that is not a positive power of two.
pub const FALLBACK_HOST_GRANULE: usize = 4096;

/// The host mapping granule: the host page size from
/// `sysconf(_SC_PAGESIZE)`, read once and cached. Every host
/// `mmap` length, `mprotect` address and length, and `munmap`
/// address and length is rounded to this granule, so the
/// runtime works on 16 KB-page Android devices where 4 KB
/// boundaries fail with EINVAL. Falls back to
/// [`FALLBACK_HOST_GRANULE`] when sysconf fails or returns a
/// non-power-of-two.
pub fn host_granule() -> usize {
    static GRANULE: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *GRANULE.get_or_init(|| {
        let raw = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        sanitize_host_granule(raw as i64)
    })
}

/// Map a raw `sysconf(_SC_PAGESIZE)` result to a usable
/// granule: the value itself when it is a positive power of
/// two, otherwise [`FALLBACK_HOST_GRANULE`].
fn sanitize_host_granule(raw: i64) -> usize {
    if raw > 0 && (raw as u64).is_power_of_two() {
        raw as usize
    } else {
        FALLBACK_HOST_GRANULE
    }
}

/// Map an injected granule to a usable one, with the same
/// rule as [`sanitize_host_granule`].
fn valid_granule(granule: usize) -> usize {
    if granule > 0 && granule.is_power_of_two() {
        granule
    } else {
        FALLBACK_HOST_GRANULE
    }
}

/// Round `v` up to a multiple of `granule` (a power of two).
/// `None` on overflow.
pub fn granule_align_up(v: usize, granule: usize) -> Option<usize> {
    let g = valid_granule(granule);
    v.checked_add(g - 1).map(|x| x & !(g - 1))
}

/// Round `v` down to a multiple of `granule` (a power of two).
pub fn granule_align_down(v: usize, granule: usize) -> usize {
    let g = valid_granule(granule);
    v & !(g - 1)
}

/// Round the byte range `[addr, addr + len)` outward to
/// granule boundaries: the start rounds down, the end rounds
/// up. Returns `(addr, len)` of the rounded range, which is
/// the only shape host `mprotect`/`munmap` calls may take.
/// `None` when `len` is zero or the range overflows.
pub fn round_host_range(addr: usize, len: usize, granule: usize) -> Option<(usize, usize)> {
    if len == 0 {
        return None;
    }
    let start = granule_align_down(addr, granule);
    let end = granule_align_up(addr.checked_add(len)?, granule)?;
    Some((start, end - start))
}

/// The host range for a guest range `[start, start + len)`
/// inside a host mapping `[base, base + host_len)`: rounded
/// outward to granule boundaries, then clamped to the mapping
/// so a host call never touches memory outside it. In
/// production `base` is granule aligned (an `mmap` result at
/// the sysconf granule) and the clamp never engages; it exists
/// for forced-granule tests on hosts whose page size is
/// smaller than the forced granule. This is the argument seam
/// every `mprotect` and `munmap` in `RealMapping` goes
/// through. `None` when the range is empty or outside the
/// mapping.
pub fn host_range_within(
    base: usize,
    host_len: usize,
    start: usize,
    len: usize,
    granule: usize,
) -> Option<(usize, usize)> {
    let (rounded_start, rounded_len) = round_host_range(start, len, granule)?;
    let map_end = base.checked_add(host_len)?;
    let clamped_start = rounded_start.max(base);
    let clamped_end = (rounded_start + rounded_len).min(map_end);
    if clamped_end <= clamped_start {
        return None;
    }
    Some((clamped_start, clamped_end - clamped_start))
}

/// Linux `MAP_FIXED_NOREPLACE` (0x100000). Not exposed by the libc
/// crate on the Android target, so it is defined here; the value is
/// the kernel constant on Linux and Android alike.
const MAP_FIXED_NOREPLACE: i32 = 0x100000;
pub const STACK_SIZE: u64 = 8 * 1024 * 1024;
/// Top of the guest stack. Darwin places the main thread stack near the
/// top of the user address space; this model uses the same region.
pub const STACK_TOP: u64 = 0x0000_7fff_ffff_0000;
/// Bump-allocator base for heap allocations in the model.
pub const HEAP_BASE: u64 = 0x0000_0001_0000_0000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GuestAddr(pub u64);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MemoryError {
    WritableExecutable { segment: String },
    InvalidRange { addr: u64, size: u64 },
    Overlap { addr: u64 },
    NotMapped { addr: u64 },
    Misaligned { addr: u64 },
    OutOfBounds { addr: u64, size: u64 },
    FileRangeOutOfBounds { fileoff: u64, filesize: u64 },
    SystemCall { call: &'static str, errno: i32 },
    NotImplemented(&'static str),
    InvalidAdvice(u32),
    InvalidFlags(u32),
}

impl fmt::Display for MemoryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WritableExecutable { segment } => {
                write!(f, "segment {segment} is writable and executable (W^X violation)")
            }
            Self::InvalidRange { addr, size } => {
                write!(f, "invalid guest range addr 0x{addr:x} size 0x{size:x}")
            }
            Self::Overlap { addr } => write!(f, "guest mapping overlaps at 0x{addr:x}"),
            Self::NotMapped { addr } => write!(f, "no guest mapping at 0x{addr:x}"),
            Self::Misaligned { addr } => write!(f, "guest address 0x{addr:x} is not page aligned"),
            Self::OutOfBounds { addr, size } => {
                write!(f, "guest range 0x{addr:x} + 0x{size:x} is outside its mapping")
            }
            Self::FileRangeOutOfBounds { fileoff, filesize } => write!(
                f,
                "segment file range offset 0x{fileoff:x} size 0x{filesize:x} is outside the file"
            ),
            Self::SystemCall { call, errno } => {
                write!(f, "{call} failed with errno {errno}")
            }
            Self::NotImplemented(m) => write!(f, "not implemented: {m}"),
            Self::InvalidAdvice(a) => {
                write!(f, "unknown madvise advice {a}")
            }
            Self::InvalidFlags(flags) => {
                write!(f, "invalid mmap/mremap flags 0x{flags:x}")
            }
        }
    }
}

impl std::error::Error for MemoryError {}

#[derive(Debug, Clone)]
pub struct Mapping {
    pub name: String,
    pub addr: GuestAddr,
    pub size: u64,
    pub prot: u32,
}

#[derive(Debug, Clone)]
struct Backing {
    addr: u64,
    data: Vec<u8>,
}

/// One file-backed range: a slice of a host file mapped into the
/// guest address space. `file` is shared with the caller, so a
/// `MAP_SHARED` write through the mapping shows up in the file.
/// `len` is the page-rounded mapping length; the file bytes cover
/// `[file_offset, file_offset + len)`.
#[derive(Debug, Clone)]
struct FileBacking {
    addr: u64,
    len: u64,
    file_offset: u64,
    file: Rc<RefCell<Vec<u8>>>,
    shared: bool,
}

#[derive(Debug)]
pub struct GuestMemory {
    mappings: Vec<Mapping>,
    backing: Vec<Backing>,
    file_backings: Vec<FileBacking>,
    next_heap: u64,
    stack_base: Option<u64>,
    /// The emulated heap break for `brk`/`sbrk`. Starts at
    /// `HEAP_BASE`.
    heap_break: u64,
    /// Recorded `madvise` calls: (addr, len, advice).
    madvise_log: Vec<(u64, u64, u32)>,
    /// Page-aligned ranges held locked by `mlock`/`mlockall`.
    /// There is no pager here, so locking only records the
    /// range; it never pages anything in or out.
    locked: Vec<(u64, u64)>,
    /// `mlockall(MCL_FUTURE)`: new mappings are locked as they
    /// are created.
    lock_future: bool,
}

impl Default for GuestMemory {
    fn default() -> Self {
        Self::new()
    }
}

fn page_align_up(v: u64) -> u64 {
    v.checked_add(PAGE_SIZE - 1)
        .map(|x| x & !(PAGE_SIZE - 1))
        .unwrap_or(u64::MAX)
}

impl GuestMemory {
    pub fn new() -> Self {
        Self {
            mappings: Vec::new(),
            backing: Vec::new(),
            file_backings: Vec::new(),
            next_heap: HEAP_BASE,
            stack_base: None,
            heap_break: HEAP_BASE,
            madvise_log: Vec::new(),
            locked: Vec::new(),
            lock_future: false,
        }
    }

    pub fn mappings(&self) -> &[Mapping] {
        &self.mappings
    }

    pub fn stack_base(&self) -> Option<u64> {
        self.stack_base
    }

    fn overlaps(&self, addr: u64, size: u64) -> bool {
        let end = match addr.checked_add(size) {
            Some(e) => e,
            None => return true,
        };
        self.mappings.iter().any(|m| {
            let m_end = m.addr.0.saturating_add(m.size);
            addr < m_end && m.addr.0 < end
        })
    }

    fn check_prot(&self, prot: u32, segment: &str) -> Result<(), MemoryError> {
        if prot & PROT_WRITE != 0 && prot & PROT_EXEC != 0 {
            return Err(MemoryError::WritableExecutable {
                segment: segment.to_string(),
            });
        }
        Ok(())
    }

    fn check_range(&self, addr: u64, size: u64) -> Result<u64, MemoryError> {
        if size == 0 {
            return Err(MemoryError::InvalidRange { addr, size });
        }
        addr.checked_add(size).ok_or(MemoryError::InvalidRange {
            addr,
            size,
        })
    }

    /// Reserve and record a mapping at an exact guest address.
    /// The address and size must be page aligned. Protection 0 is
    /// allowed here for guard pages.
    pub fn map(
        &mut self,
        addr: u64,
        size: u64,
        prot: u32,
        name: &str,
    ) -> Result<GuestAddr, MemoryError> {
        if addr % PAGE_SIZE != 0 {
            return Err(MemoryError::Misaligned { addr });
        }
        if size % PAGE_SIZE != 0 || size == 0 {
            return Err(MemoryError::InvalidRange { addr, size });
        }
        self.check_prot(prot, name)?;
        self.check_range(addr, size)?;
        if self.overlaps(addr, size) {
            return Err(MemoryError::Overlap { addr });
        }
        self.mappings.push(Mapping {
            name: name.to_string(),
            addr: GuestAddr(addr),
            size,
            prot,
        });
        self.backing.push(Backing {
            addr,
            data: vec![0u8; size as usize],
        });
        // `mlockall(MCL_FUTURE)` locks new mappings as they are
        // created. Guard pages (PROT_NONE) are never locked.
        if self.lock_future && prot != PROT_NONE {
            self.lock_range(addr, size);
        }
        Ok(GuestAddr(addr))
    }

    /// Reserve a one-page guard (PROT_NONE) mapping.
    pub fn reserve_guard(&mut self, addr: u64) -> Result<GuestAddr, MemoryError> {
        self.map(addr, PAGE_SIZE, PROT_NONE, "__guard")
    }

    /// Validates a segment mapping. Rejects W+X, zero size, address
    /// overflow, and overlapping mappings.
    pub fn map_segment(&mut self, segment: &Segment) -> Result<GuestAddr, MemoryError> {
        self.map_segment_at(segment, 0, &[])
    }

    /// Map a segment at `vmaddr + slide`, copying its file bytes from
    /// `file` into the backing store and zero-filling the rest of the
    /// segment (bss). `slide` must be aligned to the model page
    /// ([`PAGE_SIZE`]); the loader additionally enforces guest
    /// slide alignment ([`GUEST_PAGE_SIZE`]) before an image
    /// reaches the model.
    pub fn map_segment_at(
        &mut self,
        segment: &Segment,
        slide: u64,
        file: &[u8],
    ) -> Result<GuestAddr, MemoryError> {
        if slide % PAGE_SIZE != 0 {
            return Err(MemoryError::Misaligned { addr: slide });
        }
        let addr = segment.vmaddr.checked_add(slide).ok_or(MemoryError::InvalidRange {
            addr: segment.vmaddr,
            size: segment.vmsize,
        })?;
        if segment.filesize > segment.vmsize {
            return Err(MemoryError::InvalidRange {
                addr,
                size: segment.filesize,
            });
        }
        if segment.filesize > 0 {
            let end = segment.fileoff.checked_add(segment.filesize).ok_or(
                MemoryError::FileRangeOutOfBounds {
                    fileoff: segment.fileoff,
                    filesize: segment.filesize,
                },
            )?;
            if end > file.len() as u64 {
                return Err(MemoryError::FileRangeOutOfBounds {
                    fileoff: segment.fileoff,
                    filesize: segment.filesize,
                });
            }
        }
        // Real Mach-O segments are not always page sized: ld64.lld
        // emits __LINKEDIT with vmsize 0x78. dyld maps whole pages,
        // so round the mapping up to a page; the file bytes are
        // copied in and the rest of the page is zero-filled.
        let size = page_align_up(segment.vmsize);
        if size == 0 {
            return Err(MemoryError::InvalidRange {
                addr,
                size: segment.vmsize,
            });
        }
        let mapped = self.map(addr, size, segment.initprot, &segment.name)?;
        if segment.filesize > 0 {
            let src = &file[segment.fileoff as usize
                ..(segment.fileoff + segment.filesize) as usize];
            self.write_bytes(addr, src)?;
        }
        Ok(mapped)
    }

    /// Remove the mapping starting at `addr`.
    pub fn unmap(&mut self, addr: u64) -> Result<(), MemoryError> {
        let idx = self
            .mappings
            .iter()
            .position(|m| m.addr.0 == addr)
            .ok_or(MemoryError::NotMapped { addr })?;
        if self.stack_base == Some(addr) {
            self.stack_base = None;
        }
        let size = self.mappings[idx].size;
        self.mappings.remove(idx);
        self.backing.retain(|b| b.addr != addr);
        self.file_backings.retain(|f| f.addr != addr);
        self.unlock_range(addr, size);
        Ok(())
    }

    /// Change protections on a range fully inside one mapping.
    /// Rejects W+X, unmapped ranges, and ranges spanning mappings.
    pub fn protect(
        &mut self,
        addr: u64,
        size: u64,
        prot: u32,
    ) -> Result<(), MemoryError> {
        self.check_prot(prot, "protect")?;
        let end = self.check_range(addr, size)?;
        let idx = self
            .mappings
            .iter()
            .position(|m| addr >= m.addr.0 && end <= m.addr.0.saturating_add(m.size))
            .ok_or(MemoryError::NotMapped { addr })?;
        self.mappings[idx].prot = prot;
        Ok(())
    }

    /// Split the mapping (and its backing store, and any file
    /// backing) that strictly contains `at` into two mappings at
    /// `at`. No-op when `at` is exactly a mapping boundary. The
    /// caller must have found the mapping first.
    fn split_mapping_at(&mut self, at: u64) {
        let Some(idx) = self
            .mappings
            .iter()
            .position(|m| at > m.addr.0 && at < m.addr.0.saturating_add(m.size))
        else {
            return;
        };
        let orig = self.mappings[idx].clone();
        let first_size = at - orig.addr.0;
        let second_size = orig.size - first_size;
        self.mappings[idx].size = first_size;
        self.mappings.insert(
            idx + 1,
            Mapping {
                name: orig.name.clone(),
                addr: GuestAddr(at),
                size: second_size,
                prot: orig.prot,
            },
        );
        if let Some(bidx) = self
            .backing
            .iter()
            .position(|b| b.addr == orig.addr.0)
        {
            let second_data = self.backing[bidx].data[first_size as usize..].to_vec();
            self.backing[bidx].data.truncate(first_size as usize);
            self.backing.insert(
                bidx + 1,
                Backing {
                    addr: at,
                    data: second_data,
                },
            );
        }
        // A file backing spanning the split point splits with it,
        // its file offset advancing by the first half's length.
        if let Some(fidx) = self.file_backings.iter().position(|f| {
            at > f.addr && at < f.addr.saturating_add(f.len)
        }) {
            let orig_f = self.file_backings[fidx].clone();
            let first_len = at - orig_f.addr;
            self.file_backings[fidx].len = first_len;
            self.file_backings.insert(
                fidx + 1,
                FileBacking {
                    addr: at,
                    len: orig_f.len - first_len,
                    file_offset: orig_f.file_offset + first_len,
                    file: orig_f.file.clone(),
                    shared: orig_f.shared,
                },
            );
        }
    }

    /// Change protections on a subrange of one mapping. The
    /// mapping is split so only `[addr, addr + size)` gets the new
    /// protections; the rest keeps its old ones. Rejects W+X,
    /// unmapped ranges, and ranges spanning mappings.
    pub fn protect_subrange(
        &mut self,
        addr: u64,
        size: u64,
        prot: u32,
    ) -> Result<(), MemoryError> {
        self.check_prot(prot, "protect_subrange")?;
        let end = self.check_range(addr, size)?;
        if self
            .find_mapping(addr)
            .is_none_or(|m| end > m.addr.0.saturating_add(m.size))
        {
            return Err(MemoryError::NotMapped { addr });
        }
        self.split_mapping_at(addr);
        self.split_mapping_at(end);
        let idx = self
            .mappings
            .iter()
            .position(|m| m.addr.0 == addr && m.size == size)
            .ok_or(MemoryError::NotMapped { addr })?;
        self.mappings[idx].prot = prot;
        Ok(())
    }

    /// Remove exactly `[addr, addr + size)` from the address
    /// space, splitting mappings that straddle its edges so the
    /// parts outside survive. Used by `map_fixed`.
    fn remove_range(&mut self, addr: u64, size: u64) {
        let end = addr.saturating_add(size);
        self.split_mapping_at(addr);
        self.split_mapping_at(end);
        self.mappings.retain(|m| {
            let m_end = m.addr.0.saturating_add(m.size);
            !(m.addr.0 >= addr && m_end <= end)
        });
        self.backing.retain(|b| {
            let b_end = b.addr.saturating_add(b.data.len() as u64);
            !(b.addr >= addr && b_end <= end)
        });
        self.file_backings.retain(|f| {
            let f_end = f.addr.saturating_add(f.len);
            !(f.addr >= addr && f_end <= end)
        });
        if self.stack_base.is_some_and(|base| base >= addr && base < end) {
            self.stack_base = None;
        }
        self.unlock_range(addr, size);
    }

    /// `mmap` with `MAP_FIXED`: map at the exact address,
    /// replacing whatever mappings already cover the range.
    /// Page alignment, W^X, and zero-size rules are the same as
    /// `map`.
    pub fn map_fixed(
        &mut self,
        addr: u64,
        size: u64,
        prot: u32,
        name: &str,
    ) -> Result<GuestAddr, MemoryError> {
        if addr % PAGE_SIZE != 0 {
            return Err(MemoryError::Misaligned { addr });
        }
        if size % PAGE_SIZE != 0 || size == 0 {
            return Err(MemoryError::InvalidRange { addr, size });
        }
        self.check_prot(prot, name)?;
        self.check_range(addr, size)?;
        self.remove_range(addr, size);
        self.map(addr, size, prot, name)
    }

    /// `mmap` with `MAP_FIXED_NOREPLACE`: map at the exact
    /// address, failing with `Overlap` when any part of the range
    /// is already mapped instead of replacing it.
    pub fn map_fixed_noreplace(
        &mut self,
        addr: u64,
        size: u64,
        prot: u32,
        name: &str,
    ) -> Result<GuestAddr, MemoryError> {
        self.map(addr, size, prot, name)
    }

    /// Map a slice of a host file into the guest address space.
    /// The file is shared with the caller through `Rc`, so the
    /// mapping and the caller see the same bytes. `offset` is the
    /// byte offset into the file; `len` is rounded up to a page
    /// and the tail past the file bytes is zero-filled. When
    /// `shared` is set, writes through the mapping land in the
    /// file immediately; otherwise they only reach the file on
    /// `msync`.
    pub fn map_file(
        &mut self,
        addr: u64,
        file: Rc<RefCell<Vec<u8>>>,
        file_offset: u64,
        len: u64,
        prot: u32,
        name: &str,
        shared: bool,
    ) -> Result<GuestAddr, MemoryError> {
        if addr % PAGE_SIZE != 0 {
            return Err(MemoryError::Misaligned { addr });
        }
        let size = page_align_up(len);
        if size == 0 || size == u64::MAX {
            return Err(MemoryError::InvalidRange { addr, size: len });
        }
        let file_len = file.borrow().len() as u64;
        let file_end = file_offset.checked_add(len).ok_or(MemoryError::FileRangeOutOfBounds {
            fileoff: file_offset,
            filesize: len,
        })?;
        if file_end > file_len {
            return Err(MemoryError::FileRangeOutOfBounds {
                fileoff: file_offset,
                filesize: len,
            });
        }
        let mapped = self.map(addr, size, prot, name)?;
        let bytes: Vec<u8> = file.borrow()[file_offset as usize..file_end as usize].to_vec();
        self.write_bytes(addr, &bytes)?;
        self.file_backings.push(FileBacking {
            addr,
            len: size,
            file_offset,
            file,
            shared,
        });
        Ok(mapped)
    }

    /// Flush the backing store of every file-backed range
    /// overlapping `[addr, addr + len)` into its file. Fails when
    /// the range is not file-backed at all.
    pub fn msync(&mut self, addr: u64, len: u64) -> Result<(), MemoryError> {
        let end = self.check_range(addr, len)?;
        let mut backed = false;
        let backings = self.file_backings.clone();
        for f in &backings {
            let f_end = f.addr.saturating_add(f.len);
            let start = addr.max(f.addr);
            let stop = end.min(f_end);
            if start >= stop {
                continue;
            }
            backed = true;
            let bytes = self.read_bytes(start, (stop - start) as usize)?;
            let file_off = (f.file_offset + (start - f.addr)) as usize;
            f.file.borrow_mut()[file_off..file_off + bytes.len()]
                .copy_from_slice(&bytes);
        }
        if !backed {
            return Err(MemoryError::NotMapped { addr });
        }
        Ok(())
    }

    /// Bump-allocate a page-aligned region in the heap area.
    pub fn alloc(&mut self, size: u64, prot: u32, name: &str) -> Result<GuestAddr, MemoryError> {
        let aligned = page_align_up(size);
        if aligned == 0 || aligned == u64::MAX {
            return Err(MemoryError::InvalidRange {
                addr: self.next_heap,
                size,
            });
        }
        let addr = self.next_heap;
        let mapped = self.map(addr, aligned, prot, name)?;
        self.next_heap = addr.checked_add(aligned).ok_or(MemoryError::InvalidRange {
            addr,
            size: aligned,
        })?;
        Ok(mapped)
    }

    /// The current heap break. Starts at `HEAP_BASE`.
    pub fn heap_break(&self) -> u64 {
        self.heap_break
    }

    /// `sbrk(increment)`: move the heap break by `increment`
    /// bytes and return the old break. There is no live `sbrk`
    /// syscall in xnu-8796 (slot 69 is the old one, now
    /// `enosys`); dyld and libSystem emulate it in userspace
    /// over `mmap`, and this is the same shape: a bump pointer
    /// the caller moves. The bump allocator never hands out an
    /// address below the break.
    pub fn sbrk(&mut self, increment: i64) -> Result<u64, MemoryError> {
        let old = self.heap_break;
        let new = old
            .checked_add_signed(increment)
            .filter(|v| *v >= HEAP_BASE)
            .ok_or(MemoryError::InvalidRange {
                addr: old,
                size: increment as u64,
            })?;
        self.heap_break = new;
        if new > self.next_heap {
            self.next_heap = new;
        }
        Ok(old)
    }

    /// `brk(addr)`: set the heap break to `addr` and return it.
    pub fn brk(&mut self, addr: u64) -> Result<u64, MemoryError> {
        if addr < HEAP_BASE {
            return Err(MemoryError::InvalidRange { addr, size: 0 });
        }
        self.heap_break = addr;
        if addr > self.next_heap {
            self.next_heap = addr;
        }
        Ok(addr)
    }

    /// `madvise(addr, len, advice)`: the range must sit inside
    /// one mapping; the advice is recorded, nothing is paged in
    /// or out. This model has no pager: every mapped page is
    /// backed in memory.
    pub fn madvise(
        &mut self,
        addr: u64,
        len: u64,
        advice: u32,
    ) -> Result<(), MemoryError> {
        if advice > MADV_CAN_REUSE {
            return Err(MemoryError::InvalidAdvice(advice));
        }
        if addr % PAGE_SIZE != 0 {
            return Err(MemoryError::Misaligned { addr });
        }
        let end = self.check_range(addr, len)?;
        if !self.mappings.iter().any(|m| {
            addr >= m.addr.0 && end <= m.addr.0.saturating_add(m.size)
        }) {
            return Err(MemoryError::NotMapped { addr });
        }
        self.madvise_log.push((addr, len, advice));
        Ok(())
    }

    /// Recorded `madvise` calls: (addr, len, advice).
    pub fn madvise_log(&self) -> &[(u64, u64, u32)] {
        &self.madvise_log
    }

    /// `mincore(addr, len)`: one byte per page. XNU
    /// refuses no address (round 19 oracle): a page
    /// with nothing mapped reads `0x80`, and each page
    /// is judged by itself, so a range that starts
    /// inside the address space and ends past it still
    /// reports the mapped pages. Zero length is not an
    /// error. A range whose end wraps, by length or by
    /// page rounding, is `EINVAL`
    /// (`MemoryError::InvalidRange`). Every mapped page
    /// is resident here: the backing store is plain
    /// memory.
    pub fn mincore(&self, addr: u64, len: u64) -> Result<Vec<u8>, MemoryError> {
        if len == 0 {
            return Ok(Vec::new());
        }
        let end = addr
            .checked_add(len)
            .ok_or(MemoryError::InvalidRange { addr, size: len })?;
        // Page rounding of the end must not wrap either.
        end.checked_add(PAGE_SIZE - 1)
            .ok_or(MemoryError::InvalidRange { addr, size: len })?;
        let start_page = addr & !(PAGE_SIZE - 1);
        let pages = (end - start_page).div_ceil(PAGE_SIZE);
        let mut out = Vec::with_capacity(pages as usize);
        for i in 0..pages {
            let page = start_page + i * PAGE_SIZE;
            out.push(if self.find_mapping(page).is_some() {
                1
            } else {
                0x80
            });
        }
        Ok(out)
    }

    /// Merge `[addr, addr + size)` into the locked ranges,
    /// joining ranges that overlap or touch.
    fn lock_range(&mut self, addr: u64, size: u64) {
        let mut start = addr;
        let mut end = addr.saturating_add(size);
        self.locked.retain(|(a, s)| {
            let b_end = a.saturating_add(*s);
            if *a <= end && start <= b_end {
                start = start.min(*a);
                end = end.max(b_end);
                false
            } else {
                true
            }
        });
        self.locked.push((start, end - start));
        self.locked.sort_unstable();
    }

    /// Remove the intersection of `[addr, addr + size)` from the
    /// locked ranges, splitting a range that straddles the edges.
    fn unlock_range(&mut self, addr: u64, size: u64) {
        let end = addr.saturating_add(size);
        let mut kept: Vec<(u64, u64)> = Vec::new();
        for (a, s) in self.locked.drain(..) {
            let b_end = a.saturating_add(s);
            if b_end <= addr || a >= end {
                kept.push((a, s));
                continue;
            }
            if a < addr {
                kept.push((a, addr - a));
            }
            if b_end > end {
                kept.push((end, b_end - end));
            }
        }
        self.locked = kept;
    }

    /// `mremap(old_addr, old_size, new_size, flags, new_addr)`:
    /// resize the mapping starting at `old_addr`. There is no
    /// `mremap` syscall on Darwin (it is a Linux call), so this
    /// is the address-space model's version of it: shrinking
    /// drops the tail in place; growing without `MREMAP_MAYMOVE`
    /// extends in place only when the following pages are free;
    /// with `MREMAP_MAYMOVE` the mapping moves to fresh space
    /// and its bytes are copied; with `MREMAP_MAYMOVE |
    /// MREMAP_FIXED` it moves to `new_addr`. `MREMAP_FIXED`
    /// without `MAYMOVE` is rejected, as Linux rejects it. A
    /// locked source range stays locked at its new address.
    pub fn mremap(
        &mut self,
        old_addr: u64,
        old_size: u64,
        new_size: u64,
        flags: u32,
        new_addr: u64,
    ) -> Result<GuestAddr, MemoryError> {
        if flags & !(MREMAP_MAYMOVE | MREMAP_FIXED) != 0 {
            return Err(MemoryError::InvalidFlags(flags));
        }
        if flags & MREMAP_FIXED != 0 && flags & MREMAP_MAYMOVE == 0 {
            return Err(MemoryError::InvalidFlags(flags));
        }
        if old_addr % PAGE_SIZE != 0
            || old_size % PAGE_SIZE != 0
            || old_size == 0
            || new_size % PAGE_SIZE != 0
            || new_size == 0
        {
            return Err(MemoryError::InvalidRange {
                addr: old_addr,
                size: old_size,
            });
        }
        let idx = self
            .mappings
            .iter()
            .position(|m| m.addr.0 == old_addr)
            .ok_or(MemoryError::NotMapped { addr: old_addr })?;
        let mapping = self.mappings[idx].clone();
        if old_size > mapping.size {
            return Err(MemoryError::InvalidRange {
                addr: old_addr,
                size: old_size,
            });
        }
        let was_locked = self.is_locked(old_addr);
        if flags & MREMAP_FIXED != 0 {
            if new_addr % PAGE_SIZE != 0 {
                return Err(MemoryError::Misaligned { addr: new_addr });
            }
            let copy_len = old_size.min(new_size) as usize;
            let bytes = self.read_bytes(old_addr, copy_len)?;
            self.map_fixed(new_addr, new_size, mapping.prot, &mapping.name)?;
            self.write_bytes(new_addr, &bytes)?;
            self.unmap(old_addr)?;
            if was_locked {
                self.lock_range(new_addr, new_size);
            }
            return Ok(GuestAddr(new_addr));
        }
        if new_size <= old_size {
            if new_size < mapping.size {
                self.remove_range(
                    old_addr + new_size,
                    mapping.size - new_size,
                );
            }
            if was_locked {
                self.lock_range(old_addr, new_size);
            }
            return Ok(GuestAddr(old_addr));
        }
        if flags & MREMAP_MAYMOVE == 0 {
            // Extend in place: the pages after the mapping must
            // be free.
            let tail = old_addr + old_size;
            let extra = new_size - old_size;
            if self.overlaps(tail, extra) {
                return Err(MemoryError::Overlap { addr: tail });
            }
            self.mappings[idx].size = new_size;
            let back_idx = self
                .backing
                .iter()
                .position(|b| b.addr == old_addr)
                .ok_or(MemoryError::NotMapped { addr: old_addr })?;
            self.backing[back_idx].data.resize(new_size as usize, 0);
            // The bump allocator must not hand out the pages
            // the extension just claimed.
            if old_addr + new_size > self.next_heap {
                self.next_heap = old_addr + new_size;
            }
            if was_locked {
                self.lock_range(old_addr, new_size);
            }
            return Ok(GuestAddr(old_addr));
        }
        let bytes = self.read_bytes(old_addr, old_size as usize)?;
        let dest = self.alloc(new_size, mapping.prot, &mapping.name)?;
        self.write_bytes(dest.0, &bytes)?;
        self.unmap(old_addr)?;
        if was_locked {
            self.lock_range(dest.0, new_size);
        }
        Ok(dest)
    }

    /// `mlock(addr, len)`: lock the pages in the range. Every
    /// page must be mapped. Locking is recorded only; there is
    /// no pager here.
    pub fn mlock(&mut self, addr: u64, len: u64) -> Result<(), MemoryError> {
        if addr % PAGE_SIZE != 0 {
            return Err(MemoryError::Misaligned { addr });
        }
        if len == 0 {
            return Err(MemoryError::InvalidRange { addr, size: 0 });
        }
        let end = self.check_range(addr, len)?;
        let mut page = addr;
        while page < end {
            if self.find_mapping(page).is_none() {
                return Err(MemoryError::NotMapped { addr: page });
            }
            page += PAGE_SIZE;
        }
        self.lock_range(addr, len);
        Ok(())
    }

    /// `munlock(addr, len)`: unlock the pages in the range.
    pub fn munlock(&mut self, addr: u64, len: u64) -> Result<(), MemoryError> {
        if addr % PAGE_SIZE != 0 {
            return Err(MemoryError::Misaligned { addr });
        }
        if len == 0 {
            return Err(MemoryError::InvalidRange { addr, size: 0 });
        }
        self.check_range(addr, len)?;
        self.unlock_range(addr, len);
        Ok(())
    }

    /// `mlockall(flags)`: `MCL_CURRENT` locks every current
    /// mapping; `MCL_FUTURE` locks mappings created afterwards.
    /// At least one flag must be set.
    pub fn mlockall(&mut self, flags: i32) -> Result<(), MemoryError> {
        if flags & !(MCL_CURRENT | MCL_FUTURE) != 0 || flags == 0 {
            return Err(MemoryError::InvalidFlags(flags as u32));
        }
        if flags & MCL_CURRENT != 0 {
            let ranges: Vec<(u64, u64)> = self
                .mappings
                .iter()
                .filter(|m| m.prot != PROT_NONE)
                .map(|m| (m.addr.0, m.size))
                .collect();
            for (addr, size) in ranges {
                self.lock_range(addr, size);
            }
        }
        if flags & MCL_FUTURE != 0 {
            self.lock_future = true;
        }
        Ok(())
    }

    /// `munlockall()`: unlock everything and stop locking future
    /// mappings.
    pub fn munlockall(&mut self) {
        self.locked.clear();
        self.lock_future = false;
    }

    /// Locked ranges, as (addr, size) pairs, sorted by address.
    pub fn locked_ranges(&self) -> &[(u64, u64)] {
        &self.locked
    }

    /// Whether the page at `addr` is locked.
    pub fn is_locked(&self, addr: u64) -> bool {
        self.locked
            .iter()
            .any(|(a, s)| addr >= *a && addr < a.saturating_add(*s))
    }

    /// Whether `mlockall(MCL_FUTURE)` is in effect.
    pub fn lock_future(&self) -> bool {
        self.lock_future
    }

    // ------------------------------------------------------------ round 5

    /// Split the mapping starting at `addr` into two at `at`: the
    /// low part keeps `[addr, at)`, the high part `[at, end)`.
    /// Both keep the original protection and name; the backing
    /// bytes split with them. `at` must be page aligned and
    /// strictly inside the mapping.
    pub fn split_mapping(
        &mut self,
        addr: u64,
        at: u64,
    ) -> Result<(GuestAddr, GuestAddr), MemoryError> {
        if at % PAGE_SIZE != 0 {
            return Err(MemoryError::Misaligned { addr: at });
        }
        let idx = self
            .mappings
            .iter()
            .position(|m| m.addr.0 == addr)
            .ok_or(MemoryError::NotMapped { addr })?;
        let (size, prot, name) = {
            let m = &self.mappings[idx];
            (m.size, m.prot, m.name.clone())
        };
        let end = addr.saturating_add(size);
        if at <= addr || at >= end {
            return Err(MemoryError::InvalidRange { addr: at, size: 0 });
        }
        let low_size = at - addr;
        let high_size = end - at;
        self.mappings[idx].size = low_size;
        self.mappings.insert(
            idx + 1,
            Mapping {
                name: name.clone(),
                addr: GuestAddr(at),
                size: high_size,
                prot,
            },
        );
        let bidx = self
            .backing
            .iter()
            .position(|b| b.addr == addr)
            .ok_or(MemoryError::NotMapped { addr })?;
        let high_data = self.backing[bidx].data.split_off(low_size as usize);
        self.backing[bidx].data.truncate(low_size as usize);
        self.backing.insert(
            bidx + 1,
            Backing {
                addr: at,
                data: high_data,
            },
        );
        Ok((GuestAddr(addr), GuestAddr(at)))
    }

    /// Merge the mapping starting at `addr` with the next mapping
    /// when it is adjacent and shares protection and name. The
    /// merged mapping keeps the low address and the combined size.
    pub fn merge_mappings(&mut self, addr: u64) -> Result<GuestAddr, MemoryError> {
        let idx = self
            .mappings
            .iter()
            .position(|m| m.addr.0 == addr)
            .ok_or(MemoryError::NotMapped { addr })?;
        let next = match self.mappings.get(idx + 1) {
            Some(m) => m.clone(),
            None => return Err(MemoryError::NotMapped { addr }),
        };
        let cur = &self.mappings[idx];
        let end = cur.addr.0.saturating_add(cur.size);
        if next.addr.0 != end || next.prot != cur.prot || next.name != cur.name {
            return Err(MemoryError::NotMapped { addr: next.addr.0 });
        }
        let new_size = cur.size + next.size;
        self.mappings[idx].size = new_size;
        self.mappings.remove(idx + 1);
        let bidx = self
            .backing
            .iter()
            .position(|b| b.addr == addr)
            .ok_or(MemoryError::NotMapped { addr })?;
        if let Some(nbidx) = self.backing.iter().position(|b| b.addr == next.addr.0) {
            let mut high = self.backing.remove(nbidx).data;
            self.backing[bidx].data.append(&mut high);
        }
        Ok(GuestAddr(addr))
    }

    /// `madvise(MADV_DONTNEED)`: the pages in `[addr, addr+len)`
    /// are zero-filled, as the kernel discards them and a later
    /// read sees zeros. The range must sit inside one mapping.
    pub fn madvise_dontneed(&mut self, addr: u64, len: u64) -> Result<(), MemoryError> {
        if addr % PAGE_SIZE != 0 {
            return Err(MemoryError::Misaligned { addr });
        }
        let end = self.check_range(addr, len)?;
        if !self
            .mappings
            .iter()
            .any(|m| addr >= m.addr.0 && end <= m.addr.0.saturating_add(m.size))
        {
            return Err(MemoryError::NotMapped { addr });
        }
        let (idx, off) = self.backing_index(addr, len)?;
        self.backing[idx].data[off..off + len as usize].fill(0);
        self.madvise_log.push((addr, len, MADV_DONTNEED));
        Ok(())
    }

    /// `madvise(MADV_FREE)`: the pages are marked reusable. The
    /// contents are kept here (the kernel may discard them under
    /// pressure); only the advice is recorded.
    pub fn madvise_free(&mut self, addr: u64, len: u64) -> Result<(), MemoryError> {
        self.madvise(addr, len, MADV_FREE)
    }

    /// Map a stack that grows downward: the mapping starts at
    /// `addr` and `grow_down` extends it toward lower addresses
    /// when the pages below are free. The new bytes are zero.
    pub fn map_growsdown(
        &mut self,
        addr: u64,
        size: u64,
        prot: u32,
        name: &str,
    ) -> Result<GuestAddr, MemoryError> {
        self.map(addr, size, prot, name)
    }

    /// Extend the mapping starting at `addr` downward by `len`
    /// bytes, when the pages below are free. Returns the new low
    /// address.
    pub fn grow_down(&mut self, addr: u64, len: u64) -> Result<GuestAddr, MemoryError> {
        if len % PAGE_SIZE != 0 || len == 0 {
            return Err(MemoryError::InvalidRange { addr, size: len });
        }
        let idx = self
            .mappings
            .iter()
            .position(|m| m.addr.0 == addr)
            .ok_or(MemoryError::NotMapped { addr })?;
        let new_addr = addr.checked_sub(len).ok_or(MemoryError::InvalidRange {
            addr,
            size: len,
        })?;
        if self.overlaps(new_addr, len) {
            return Err(MemoryError::Overlap { addr: new_addr });
        }
        let (prot, name) = {
            let m = &self.mappings[idx];
            (m.prot, m.name.clone())
        };
        self.mappings[idx].addr = GuestAddr(new_addr);
        self.mappings[idx].size += len;
        let bidx = self
            .backing
            .iter()
            .position(|b| b.addr == addr)
            .ok_or(MemoryError::NotMapped { addr })?;
        let mut grown = vec![0u8; len as usize];
        grown.append(&mut self.backing[bidx].data);
        self.backing[bidx].data = grown;
        self.backing[bidx].addr = new_addr;
        let _ = (prot, name);
        Ok(GuestAddr(new_addr))
    }

    /// (mapping count, total mapped bytes, locked bytes).
    pub fn mapping_stats(&self) -> (usize, u64, u64) {
        let total: u64 = self.mappings.iter().map(|m| m.size).sum();
        let locked: u64 = self.locked.iter().map(|(_, s)| *s).sum();
        (self.mappings.len(), total, locked)
    }

    /// Whether `[addr, addr+len)` is fully mapped and non-empty.
    pub fn validate_range(&self, addr: u64, len: u64) -> bool {
        len > 0 && self.is_mapped(addr, len)
    }

    /// Allocate the main thread stack with a guard page below it.
    /// Returns (stack base, stack top). The top is 16-byte aligned.
    pub fn alloc_stack(&mut self, size: u64) -> Result<(u64, u64), MemoryError> {
        let aligned = page_align_up(size);
        if aligned == 0 {
            return Err(MemoryError::InvalidRange { addr: 0, size });
        }
        let base = STACK_TOP
            .checked_sub(aligned)
            .ok_or(MemoryError::InvalidRange {
                addr: STACK_TOP,
                size: aligned,
            })?;
        let guard = base.checked_sub(PAGE_SIZE).ok_or(MemoryError::InvalidRange {
            addr: base,
            size: PAGE_SIZE,
        })?;
        self.reserve_guard(guard)?;
        self.map(base, aligned, PROT_READ | PROT_WRITE, "__stack")?;
        self.stack_base = Some(base);
        Ok((base, STACK_TOP))
    }

    pub fn find_mapping(&self, addr: u64) -> Option<&Mapping> {
        self.mappings
            .iter()
            .find(|m| addr >= m.addr.0 && addr < m.addr.0.saturating_add(m.size))
    }

    pub fn is_mapped(&self, addr: u64, size: u64) -> bool {
        let end = match addr.checked_add(size) {
            Some(e) => e,
            None => return false,
        };
        self.mappings
            .iter()
            .any(|m| addr >= m.addr.0 && end <= m.addr.0.saturating_add(m.size))
    }

    fn backing_index(&self, addr: u64, size: u64) -> Result<(usize, usize), MemoryError> {
        let end = self.check_range(addr, size)?;
        let (idx, _) = self
            .backing
            .iter()
            .enumerate()
            .find(|(_, b)| addr >= b.addr && end <= b.addr.saturating_add(b.data.len() as u64))
            .ok_or(MemoryError::OutOfBounds { addr, size })?;
        let off = (addr - self.backing[idx].addr) as usize;
        Ok((idx, off))
    }

    /// Copy bytes into a mapped range. The range must be mapped; the
    /// caller is responsible for protection state (the loader writes
    /// file bytes while mapping, before the final protections apply).
    pub fn write_bytes(&mut self, addr: u64, data: &[u8]) -> Result<(), MemoryError> {
        if data.is_empty() {
            return Ok(());
        }
        let (idx, off) = self.backing_index(addr, data.len() as u64)?;
        self.backing[idx].data[off..off + data.len()].copy_from_slice(data);
        // `MAP_SHARED` file mappings write through to the file
        // immediately, like a real shared mapping.
        let end = addr + data.len() as u64;
        let backings = self.file_backings.clone();
        for f in backings.iter().filter(|f| f.shared) {
            let f_end = f.addr.saturating_add(f.len);
            let start = addr.max(f.addr);
            let stop = end.min(f_end);
            if start >= stop {
                continue;
            }
            let file_off = (f.file_offset + (start - f.addr)) as usize;
            let data_off = (start - addr) as usize;
            let n = (stop - start) as usize;
            f.file.borrow_mut()[file_off..file_off + n]
                .copy_from_slice(&data[data_off..data_off + n]);
        }
        Ok(())
    }

    pub fn read_bytes(&self, addr: u64, len: usize) -> Result<Vec<u8>, MemoryError> {
        if len == 0 {
            return Ok(Vec::new());
        }
        let (idx, off) = self.backing_index(addr, len as u64)?;
        Ok(self.backing[idx].data[off..off + len].to_vec())
    }

    pub fn read_u64(&self, addr: u64) -> Result<u64, MemoryError> {
        let bytes = self.read_bytes(addr, 8)?;
        Ok(u64::from_le_bytes(bytes.try_into().unwrap()))
    }
}

/// A real host mapping: one `mmap` region that can hold guest code or a
/// guest stack. W^X is enforced the same way as in the model: a mapping
/// is created RW, bytes are copied in, then it is switched to its final
/// protections, which are never RWX. An executable mapping ends RX.
/// The mapping is unmapped on drop.
///
/// Host independence: every host call rounds to the mapping's
/// host granule ([`host_granule`] in production), never to the
/// model [`PAGE_SIZE`]. The exposed length (`len`) keeps model
/// granularity — `page_align_up` at 4096 — while the host
/// mapping (`host_len`) is the granule-rounded length actually
/// passed to `mmap`/`mprotect`/`munmap`. On a 16 KB-page
/// device a 4096-byte model mapping occupies one 16384-byte
/// host granule; the padding past `len` is host slack, never
/// exposed as guest bytes.
pub struct RealMapping {
    /// Base of the host `mmap` region (the `munmap` address).
    base: *mut u8,
    /// Granule-rounded host mapping length.
    host_len: usize,
    /// Exposed start: `base`, except file-backed mappings
    /// whose file offset falls inside a granule, where it is
    /// `base + (offset % granule)`.
    ptr: *mut u8,
    /// Exposed length at model granularity.
    len: usize,
    /// Host granule this mapping rounds to.
    granule: usize,
    /// Final protections, in guest PROT_* bits.
    prot: u32,
}

fn guest_prot_to_host(prot: u32) -> i32 {
    let mut host = 0;
    if prot & PROT_READ != 0 {
        host |= libc::PROT_READ;
    }
    if prot & PROT_WRITE != 0 {
        host |= libc::PROT_WRITE;
    }
    if prot & PROT_EXEC != 0 {
        host |= libc::PROT_EXEC;
    }
    host
}

impl RealMapping {
    /// `mmap` an anonymous RW region of `host_len` bytes.
    /// `host_len` must already be granule rounded by the
    /// caller; the debug assertion keeps that contract.
    fn mmap_rw(host_len: usize, granule: usize) -> Result<*mut u8, MemoryError> {
        if host_len == 0 {
            return Err(MemoryError::InvalidRange { addr: 0, size: 0 });
        }
        debug_assert_eq!(host_len % valid_granule(granule), 0);
        let ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                host_len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                -1,
                0,
            )
        };
        if ptr == libc::MAP_FAILED {
            return Err(MemoryError::SystemCall {
                call: "mmap",
                errno: std::io::Error::last_os_error()
                    .raw_os_error()
                    .unwrap_or(-1),
            });
        }
        Ok(ptr as *mut u8)
    }

    /// Map `bytes` and finish with `final_prot` (guest PROT_* bits).
    /// Rejects W+X. The bytes are copied while the mapping is RW, then
    /// `mprotect` switches it to the final protections. For an
    /// executable mapping the instruction cache is flushed after the
    /// copy, which real ARM64 hardware needs before executing code
    /// that was just written.
    pub fn new_with_prot(bytes: &[u8], final_prot: u32) -> Result<Self, MemoryError> {
        Self::new_with_prot_granule(bytes, final_prot, host_granule())
    }

    /// [`Self::new_with_prot`] with an explicit host granule.
    /// Production paths pass [`host_granule`]; tests force
    /// 4096 and 16384 to prove granule independence.
    pub fn new_with_prot_granule(
        bytes: &[u8],
        final_prot: u32,
        granule: usize,
    ) -> Result<Self, MemoryError> {
        if final_prot & PROT_WRITE != 0 && final_prot & PROT_EXEC != 0 {
            return Err(MemoryError::WritableExecutable {
                segment: "real mapping".to_string(),
            });
        }
        let granule = valid_granule(granule);
        let len = page_align_up(bytes.len() as u64);
        if len == 0 || len == u64::MAX {
            return Err(MemoryError::InvalidRange {
                addr: 0,
                size: bytes.len() as u64,
            });
        }
        let len = len as usize;
        let host_len = granule_align_up(len, granule).ok_or(MemoryError::InvalidRange {
            addr: 0,
            size: bytes.len() as u64,
        })?;
        let ptr = Self::mmap_rw(host_len, granule)?;
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
            std::ptr::write_bytes(ptr.add(bytes.len()), 0, host_len - bytes.len());
        }
        if final_prot & PROT_EXEC != 0 {
            #[cfg(target_arch = "aarch64")]
            unsafe {
                clear_instruction_cache(ptr, ptr.add(host_len));
            }
        }
        let host_prot = guest_prot_to_host(final_prot);
        let (maddr, mlen) =
            host_range_within(ptr as usize, host_len, ptr as usize, host_len, granule)
                .expect("whole-mapping range is inside the mapping");
        let rc = unsafe { libc::mprotect(maddr as *mut libc::c_void, mlen, host_prot) };
        if rc != 0 {
            let errno = std::io::Error::last_os_error()
                .raw_os_error()
                .unwrap_or(-1);
            // Setup-abort cleanup: this mapping never became
            // guest-visible, so the unmap is not a teardown and
            // stays untimed (see `teardown_timing`).
            unsafe {
                libc::munmap(maddr as *mut libc::c_void, mlen);
            }
            return Err(MemoryError::SystemCall {
                call: "mprotect",
                errno,
            });
        }
        Ok(Self {
            base: ptr,
            host_len,
            ptr,
            len,
            granule,
            prot: final_prot,
        })
    }

    /// Map `bytes` at the fixed host address `addr` (page aligned),
    /// finishing with `final_prot`. Uses MAP_FIXED_NOREPLACE, so the
    /// call fails instead of clobbering an existing mapping. This is
    /// the path guest code that references its own segments by guest
    /// address needs: the segment must live at its guest address in
    /// the host process, not at an arbitrary mmap address.
    pub fn new_fixed(bytes: &[u8], addr: u64, final_prot: u32) -> Result<Self, MemoryError> {
        Self::new_fixed_granule(bytes, addr, final_prot, host_granule())
    }

    /// [`Self::new_fixed`] with an explicit host granule.
    /// A fixed host mapping cannot round its address — guest
    /// code needs the exact address — so `addr` must be
    /// aligned to the host granule as well as to the model
    /// page; a sub-granule address is `Misaligned`, never a
    /// sub-granule `mmap`. Real arm64 iOS segment addresses
    /// are 16384 aligned, so this holds on 16 KB-page devices.
    pub fn new_fixed_granule(
        bytes: &[u8],
        addr: u64,
        final_prot: u32,
        granule: usize,
    ) -> Result<Self, MemoryError> {
        if final_prot & PROT_WRITE != 0 && final_prot & PROT_EXEC != 0 {
            return Err(MemoryError::WritableExecutable {
                segment: "fixed mapping".to_string(),
            });
        }
        let granule = valid_granule(granule);
        if addr % PAGE_SIZE != 0 || addr % granule as u64 != 0 {
            return Err(MemoryError::Misaligned { addr });
        }
        let len = page_align_up(bytes.len() as u64);
        if len == 0 || len == u64::MAX {
            return Err(MemoryError::InvalidRange {
                addr,
                size: bytes.len() as u64,
            });
        }
        let len = len as usize;
        let host_len = granule_align_up(len, granule).ok_or(MemoryError::InvalidRange {
            addr,
            size: bytes.len() as u64,
        })?;
        let ptr = unsafe {
            libc::mmap(
                addr as *mut libc::c_void,
                host_len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | MAP_FIXED_NOREPLACE,
                -1,
                0,
            )
        };
        if ptr == libc::MAP_FAILED {
            return Err(MemoryError::SystemCall {
                call: "mmap",
                errno: std::io::Error::last_os_error().raw_os_error().unwrap_or(-1),
            });
        }
        let ptr = ptr as *mut u8;
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
            std::ptr::write_bytes(ptr.add(bytes.len()), 0, host_len - bytes.len());
        }
        if final_prot & PROT_EXEC != 0 {
            #[cfg(target_arch = "aarch64")]
            unsafe {
                clear_instruction_cache(ptr, ptr.add(host_len));
            }
        }
        let host_prot = guest_prot_to_host(final_prot);
        let (maddr, mlen) =
            host_range_within(ptr as usize, host_len, ptr as usize, host_len, granule)
                .expect("whole-mapping range is inside the mapping");
        let rc = unsafe { libc::mprotect(maddr as *mut libc::c_void, mlen, host_prot) };
        if rc != 0 {
            let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(-1);
            // Setup-abort cleanup: this mapping never became
            // guest-visible, so the unmap is not a teardown and
            // stays untimed (see `teardown_timing`).
            unsafe {
                libc::munmap(maddr as *mut libc::c_void, mlen);
            }
            return Err(MemoryError::SystemCall {
                call: "mprotect",
                errno,
            });
        }
        Ok(Self {
            base: ptr,
            host_len,
            ptr,
            len,
            granule,
            prot: final_prot,
        })
    }

    /// Map guest code: RW, copy, flush the instruction cache, then RX.
    pub fn new_exec(code: &[u8]) -> Result<Self, MemoryError> {
        Self::new_with_prot(code, PROT_READ | PROT_EXEC)
    }

    /// [`Self::new_exec`] with an explicit host granule.
    pub fn new_exec_granule(code: &[u8], granule: usize) -> Result<Self, MemoryError> {
        Self::new_with_prot_granule(code, PROT_READ | PROT_EXEC, granule)
    }

    /// Map a writable stack region of `size` bytes (page aligned up).
    pub fn new_stack(size: usize) -> Result<Self, MemoryError> {
        Self::new_stack_granule(size, host_granule())
    }

    /// [`Self::new_stack`] with an explicit host granule. The
    /// exposed length stays the model page rounding of
    /// `size`, so stack-top arithmetic (`ptr + len`) is
    /// unchanged on any host granule.
    pub fn new_stack_granule(size: usize, granule: usize) -> Result<Self, MemoryError> {
        let granule = valid_granule(granule);
        let len = page_align_up(size as u64);
        if len == 0 || len == u64::MAX {
            return Err(MemoryError::InvalidRange {
                addr: 0,
                size: size as u64,
            });
        }
        let len = len as usize;
        let host_len = granule_align_up(len, granule).ok_or(MemoryError::InvalidRange {
            addr: 0,
            size: size as u64,
        })?;
        let ptr = Self::mmap_rw(host_len, granule)?;
        Ok(Self {
            base: ptr,
            host_len,
            ptr,
            len,
            granule,
            prot: PROT_READ | PROT_WRITE,
        })
    }

    /// Map `len` bytes of `file` starting at `offset` into a real
    /// host mapping, the way `mmap` with a file descriptor does.
    /// `offset` must be page aligned and `len` is rounded up to a
    /// page. `shared` picks `MAP_SHARED` (writes land in the file)
    /// over `MAP_PRIVATE` (writes stay in the mapping). W^X is
    /// rejected, and an executable mapping gets its instruction
    /// cache flushed on AArch64.
    pub fn new_file_backed(
        file: &std::fs::File,
        offset: u64,
        len: usize,
        prot: u32,
        shared: bool,
    ) -> Result<Self, MemoryError> {
        Self::new_file_backed_granule(file, offset, len, prot, shared, host_granule())
    }

    /// [`Self::new_file_backed`] with an explicit host
    /// granule. The kernel requires a file `mmap` offset at a
    /// host granule boundary, so a model-page-aligned offset
    /// inside a granule maps from the granule floor: the host
    /// mapping starts at `offset - (offset % granule)`, the
    /// exposed pointer sits `offset % granule` bytes into it,
    /// and `munmap` still gets the true base. File bytes
    /// before `offset` inside the first granule are mapped
    /// but never exposed.
    pub fn new_file_backed_granule(
        file: &std::fs::File,
        offset: u64,
        len: usize,
        prot: u32,
        shared: bool,
        granule: usize,
    ) -> Result<Self, MemoryError> {
        use std::os::unix::io::AsRawFd;
        if prot & PROT_WRITE != 0 && prot & PROT_EXEC != 0 {
            return Err(MemoryError::WritableExecutable {
                segment: "file-backed mapping".to_string(),
            });
        }
        let granule = valid_granule(granule);
        if offset % PAGE_SIZE != 0 {
            return Err(MemoryError::Misaligned { addr: offset });
        }
        let mapped_len = page_align_up(len as u64);
        if mapped_len == 0 || mapped_len == u64::MAX {
            return Err(MemoryError::InvalidRange {
                addr: offset,
                size: len as u64,
            });
        }
        let mapped_len = mapped_len as usize;
        let delta = (offset % granule as u64) as usize;
        let map_offset = offset - delta as u64;
        let host_len =
            granule_align_up(delta + mapped_len, granule).ok_or(MemoryError::InvalidRange {
                addr: offset,
                size: len as u64,
            })?;
        let host_prot = guest_prot_to_host(prot);
        let flags = if shared {
            libc::MAP_SHARED
        } else {
            libc::MAP_PRIVATE
        };
        let base = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                host_len,
                host_prot,
                flags,
                file.as_raw_fd(),
                map_offset as libc::off_t,
            )
        };
        if base == libc::MAP_FAILED {
            return Err(MemoryError::SystemCall {
                call: "mmap",
                errno: std::io::Error::last_os_error().raw_os_error().unwrap_or(-1),
            });
        }
        let base = base as *mut u8;
        let ptr = unsafe { base.add(delta) };
        if prot & PROT_EXEC != 0 {
            #[cfg(target_arch = "aarch64")]
            unsafe {
                clear_instruction_cache(ptr, ptr.add(mapped_len));
            }
        }
        Ok(Self {
            base,
            host_len,
            ptr,
            len: mapped_len,
            granule,
            prot,
        })
    }

    /// Change the whole mapping to `prot` (guest PROT_* bits).
    /// Rejects W+X. Flushing the instruction cache when EXEC is
    /// added, so code written while the mapping was writable runs.
    pub fn protect(&mut self, prot: u32) -> Result<(), MemoryError> {
        if prot & PROT_WRITE != 0 && prot & PROT_EXEC != 0 {
            return Err(MemoryError::WritableExecutable {
                segment: "real mapping".to_string(),
            });
        }
        if prot & !(PROT_READ | PROT_WRITE | PROT_EXEC) != 0 {
            return Err(MemoryError::InvalidRange {
                addr: self.ptr as u64,
                size: self.len as u64,
            });
        }
        if prot & PROT_EXEC != 0 {
            #[cfg(target_arch = "aarch64")]
            unsafe {
                clear_instruction_cache(self.ptr, self.ptr.add(self.len));
            }
        }
        // Whole-mapping protect covers the full host mapping,
        // granule padding included: the host range is the
        // granule-rounded mapping, never the model length.
        let host_prot = guest_prot_to_host(prot);
        let (maddr, mlen) = host_range_within(
            self.base as usize,
            self.host_len,
            self.base as usize,
            self.host_len,
            self.granule,
        )
        .expect("whole-mapping range is inside the mapping");
        let rc = unsafe { libc::mprotect(maddr as *mut libc::c_void, mlen, host_prot) };
        if rc != 0 {
            return Err(MemoryError::SystemCall {
                call: "mprotect",
                errno: std::io::Error::last_os_error().raw_os_error().unwrap_or(-1),
            });
        }
        self.prot = prot;
        Ok(())
    }

    /// Change protections on `[offset, offset + len)` inside the
    /// mapping, the way `mprotect` on a subrange does. Offset and
    /// length must be model-page aligned and inside the exposed
    /// mapping. W+X is rejected. `prot()` still reports the
    /// whole-mapping protections from construction; it does not
    /// track subrange changes.
    ///
    /// Host reality: the host `mprotect` range rounds outward
    /// to host granule boundaries ([`host_range_within`]), so
    /// a guest protection change covering part of a host
    /// granule applies to the whole granule — model pages
    /// sharing that granule take the new protection too. The
    /// guest model (`GuestMemory`) still tracks protections
    /// per model page; only the host enforcement is coarser,
    /// exactly as on a 16 KB-page device under a 4 KB model.
    pub fn protect_range(&mut self, offset: usize, len: usize, prot: u32) -> Result<(), MemoryError> {
        if prot & PROT_WRITE != 0 && prot & PROT_EXEC != 0 {
            return Err(MemoryError::WritableExecutable {
                segment: "real mapping subrange".to_string(),
            });
        }
        if offset % PAGE_SIZE as usize != 0 || len % PAGE_SIZE as usize != 0 || len == 0 {
            return Err(MemoryError::InvalidRange {
                addr: self.ptr as u64 + offset as u64,
                size: len as u64,
            });
        }
        if offset.checked_add(len).is_none_or(|end| end > self.len) {
            return Err(MemoryError::OutOfBounds {
                addr: self.ptr as u64 + offset as u64,
                size: len as u64,
            });
        }
        if prot & PROT_EXEC != 0 {
            #[cfg(target_arch = "aarch64")]
            unsafe {
                clear_instruction_cache(
                    self.ptr.add(offset),
                    self.ptr.add(offset + len),
                );
            }
        }
        let host_prot = guest_prot_to_host(prot);
        // Round the guest subrange outward to host granule
        // boundaries, clamped to this mapping: the host call
        // never passes a sub-granule boundary and never
        // touches a neighboring mapping.
        let (maddr, mlen) = host_range_within(
            self.base as usize,
            self.host_len,
            self.ptr as usize + offset,
            len,
            self.granule,
        )
        .ok_or(MemoryError::OutOfBounds {
            addr: self.ptr as u64 + offset as u64,
            size: len as u64,
        })?;
        let rc = unsafe { libc::mprotect(maddr as *mut libc::c_void, mlen, host_prot) };
        if rc != 0 {
            return Err(MemoryError::SystemCall {
                call: "mprotect",
                errno: std::io::Error::last_os_error().raw_os_error().unwrap_or(-1),
            });
        }
        Ok(())
    }

    pub fn as_ptr(&self) -> *mut u8 {
        self.ptr
    }

    pub fn len(&self) -> usize {
        self.len
    }

    /// Host granule this mapping rounds its host calls to.
    pub fn granule(&self) -> usize {
        self.granule
    }

    /// Granule-rounded host mapping length: the length passed
    /// to `mmap`/`munmap`, as opposed to the model-granularity
    /// exposed [`Self::len`].
    pub fn host_len(&self) -> usize {
        self.host_len
    }

    /// Base of the host mapping (the `munmap` address).
    /// Equals [`Self::as_ptr`] except for file-backed
    /// mappings whose offset falls inside a granule.
    pub fn base_ptr(&self) -> *mut u8 {
        self.base
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn prot(&self) -> u32 {
        self.prot
    }

    pub fn as_slice(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
    }

    /// Mutable access to the mapping. Only valid while it is writable;
    /// calling this on an RX mapping and writing through it faults.
    pub fn as_mut_slice(&mut self) -> &mut [u8] {
        unsafe { std::slice::from_raw_parts_mut(self.ptr, self.len) }
    }
}

impl Drop for RealMapping {
    fn drop(&mut self) {
        if !self.base.is_null() && self.host_len > 0 {
            // Unmap exactly the host mapping: the seam rounds
            // to the granule and clamps to [base, base +
            // host_len), so drop never unmaps outside the
            // rounded range and never leaves a granule tail
            // mapped. The unmap is timed so a slow teardown is
            // attributable instead of stalling invisibly on the
            // calling guest thread; see `teardown_timing`.
            if let Some((maddr, mlen)) = host_range_within(
                self.base as usize,
                self.host_len,
                self.base as usize,
                self.host_len,
                self.granule,
            ) {
                teardown_timing::time_teardown(mlen as u64, 1, || unsafe {
                    libc::munmap(maddr as *mut libc::c_void, mlen);
                });
            }
        }
    }
}

/// Flush the instruction cache for `[start, end)`. On AArch64 the
/// mechanism is cache maintenance by address, which EL0 can do: clean
/// the data cache to the point of unification, then invalidate the
/// instruction cache, line by line, then a barrier. Real hardware
/// needs this after writing code that is about to execute. The step
/// is 64 bytes, the architected minimum cache line size, so no
/// `CTR_EL0` read is needed. Under QEMU user mode these instructions
/// are no-ops: QEMU invalidates translated blocks on writes.
#[cfg(target_arch = "aarch64")]
unsafe fn clear_instruction_cache(start: *mut u8, end: *mut u8) {
    let mut addr = start as usize & !63;
    let end = end as usize;
    while addr < end {
        unsafe {
            core::arch::asm!(
                "dc cvau, {addr}",
                "ic ivau, {addr}",
                addr = in(reg) addr,
                options(nostack, preserves_flags),
            );
        }
        addr += 64;
    }
    unsafe {
        core::arch::asm!("dsb ish", "isb", options(nostack, preserves_flags));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn segment(name: &str, vmaddr: u64, vmsize: u64, prot: u32) -> Segment {
        Segment {
            name: name.to_string(),
            vmaddr,
            vmsize,
            fileoff: 0,
            filesize: 0,
            maxprot: prot,
            initprot: prot,
            flags: 0,
            sections: Vec::new(),
        }
    }

    #[test]
    fn rejects_writable_executable() {
        let mut mem = GuestMemory::new();
        let seg = segment("__DATA", 0x1000, 0x1000, PROT_READ | PROT_WRITE | PROT_EXEC);
        assert!(matches!(
            mem.map_segment(&seg),
            Err(MemoryError::WritableExecutable { .. })
        ));
    }

    #[test]
    fn fixed_mapping_lands_at_the_requested_address() {
        // A high, normally free address in the user address space.
        let addr: u64 = 0x0000_7000_0000_0000;
        let bytes = [0x40, 0x05, 0x80, 0xd2, 0xc0, 0x03, 0x5f, 0xd6];
        let mapping =
            RealMapping::new_fixed(&bytes, addr, PROT_READ | PROT_EXEC).unwrap();
        assert_eq!(mapping.as_ptr() as u64, addr);
        assert_eq!(mapping.as_slice()[..8], bytes);
        // A second fixed mapping at the same address must fail
        // instead of replacing the first.
        assert!(matches!(
            RealMapping::new_fixed(&bytes, addr, PROT_READ),
            Err(MemoryError::SystemCall { .. })
        ));
        // Misaligned addresses and W+X are rejected.
        assert!(matches!(
            RealMapping::new_fixed(&bytes, addr + 1, PROT_READ),
            Err(MemoryError::Misaligned { .. })
        ));
        assert!(matches!(
            RealMapping::new_fixed(&bytes, addr + 0x1000, PROT_READ | PROT_WRITE | PROT_EXEC),
            Err(MemoryError::WritableExecutable { .. })
        ));
        drop(mapping);
    }

    #[test]
    fn accepts_read_execute_and_rejects_overlap() {
        let mut mem = GuestMemory::new();
        let text = segment("__TEXT", 0x1000, 0x2000, PROT_READ | PROT_EXEC);
        assert!(mem.map_segment(&text).is_ok());
        let dup = segment("__TEXT2", 0x2000, 0x1000, PROT_READ);
        assert!(matches!(
            mem.map_segment(&dup),
            Err(MemoryError::Overlap { .. })
        ));
    }

    #[test]
    fn map_segment_at_copies_file_bytes_and_zero_fills() {
        let mut mem = GuestMemory::new();
        let mut file = vec![0u8; 0x2000];
        file[0x100..0x104].copy_from_slice(&[0x40, 0x05, 0x80, 0xd2]);
        let seg = Segment {
            name: "__TEXT".to_string(),
            vmaddr: 0x1000_0000,
            vmsize: 0x4000,
            fileoff: 0x100,
            filesize: 4,
            maxprot: PROT_READ | PROT_EXEC,
            initprot: PROT_READ | PROT_EXEC,
            flags: 0,
            sections: Vec::new(),
        };
        let addr = mem.map_segment_at(&seg, 0x1000, &file).unwrap();
        assert_eq!(addr.0, 0x1000_1000);
        assert_eq!(
            mem.read_bytes(0x1000_1000, 4).unwrap(),
            vec![0x40, 0x05, 0x80, 0xd2]
        );
        assert_eq!(mem.read_bytes(0x1000_1004, 4).unwrap(), vec![0, 0, 0, 0]);
    }

    #[test]
    fn map_segment_at_rejects_file_range_outside_file() {
        let mut mem = GuestMemory::new();
        let seg = Segment {
            name: "__TEXT".to_string(),
            vmaddr: 0x1000_0000,
            vmsize: 0x4000,
            fileoff: 0x5000,
            filesize: 0x100,
            maxprot: PROT_READ | PROT_EXEC,
            initprot: PROT_READ | PROT_EXEC,
            flags: 0,
            sections: Vec::new(),
        };
        assert!(matches!(
            mem.map_segment_at(&seg, 0, &[0u8; 0x100]),
            Err(MemoryError::FileRangeOutOfBounds { .. })
        ));
    }

    #[test]
    fn protect_rejects_wx_and_unmapped() {
        let mut mem = GuestMemory::new();
        mem.map(0x2000, 0x1000, PROT_READ, "__DATA").unwrap();
        assert!(matches!(
            mem.protect(0x2000, 0x1000, PROT_READ | PROT_WRITE | PROT_EXEC),
            Err(MemoryError::WritableExecutable { .. })
        ));
        assert!(mem.protect(0x2000, 0x1000, PROT_READ | PROT_WRITE).is_ok());
        assert_eq!(mem.mappings()[0].prot, PROT_READ | PROT_WRITE);
        assert!(matches!(
            mem.protect(0x9000, 0x1000, PROT_READ),
            Err(MemoryError::NotMapped { .. })
        ));
    }

    #[test]
    fn alloc_stack_places_guard_below_stack() {
        let mut mem = GuestMemory::new();
        let (base, top) = mem.alloc_stack(STACK_SIZE).unwrap();
        assert_eq!(top, STACK_TOP);
        assert_eq!(base, STACK_TOP - STACK_SIZE);
        let guard = mem.find_mapping(base - PAGE_SIZE).unwrap();
        assert_eq!(guard.prot, PROT_NONE);
        assert_eq!(guard.name, "__guard");
    }

    #[test]
    fn alloc_heap_is_page_aligned_and_readable() {
        let mut mem = GuestMemory::new();
        let a = mem.alloc(100, PROT_READ | PROT_WRITE, "__heap").unwrap();
        assert_eq!(a.0, HEAP_BASE);
        mem.write_bytes(a.0, b"hi").unwrap();
        assert_eq!(mem.read_bytes(a.0, 2).unwrap(), b"hi");
        assert!(matches!(
            mem.read_bytes(a.0 + 0x1000, 1),
            Err(MemoryError::OutOfBounds { .. })
        ));
    }

    #[test]
    fn real_mapping_exec_is_readable_and_not_writable_executable() {
        let code = [0x40u8, 0x05, 0x80, 0xd2, 0xc0, 0x03, 0x5f, 0xd6];
        let mapping = RealMapping::new_exec(&code).unwrap();
        assert_eq!(mapping.prot(), PROT_READ | PROT_EXEC);
        assert_eq!(&mapping.as_slice()[..8], &code);
        assert!(mapping.len() >= 8 && mapping.len() % PAGE_SIZE as usize == 0);
        // The rest of the page is zero-filled.
        assert!(mapping.as_slice()[8..].iter().all(|b| *b == 0));
    }

    #[test]
    fn real_mapping_rejects_wx_final_prot() {
        let code = [0u8; 8];
        assert!(matches!(
            RealMapping::new_with_prot(&code, PROT_READ | PROT_WRITE | PROT_EXEC),
            Err(MemoryError::WritableExecutable { .. })
        ));
    }

    #[test]
    fn real_mapping_stack_is_writable() {
        let mut stack = RealMapping::new_stack(8192).unwrap();
        assert_eq!(stack.prot(), PROT_READ | PROT_WRITE);
        stack.as_mut_slice()[0] = 0xaa;
        assert_eq!(stack.as_slice()[0], 0xaa);
    }

    #[test]
    fn unmap_removes_mapping_and_backing() {
        let mut mem = GuestMemory::new();
        mem.map(0x3000, 0x1000, PROT_READ, "__DATA").unwrap();
        mem.unmap(0x3000).unwrap();
        assert!(!mem.is_mapped(0x3000, 8));
        assert!(matches!(
            mem.unmap(0x3000),
            Err(MemoryError::NotMapped { .. })
        ));
    }

    #[test]
    fn map_fixed_replaces_overlapping_mapping() {
        let mut mem = GuestMemory::new();
        mem.map(0x4000, 0x2000, PROT_READ | PROT_WRITE, "__OLD").unwrap();
        mem.write_bytes(0x4000, b"old").unwrap();
        // MAP_FIXED over the second page only: the first page
        // survives with its bytes, the second is replaced.
        mem.map_fixed(0x5000, 0x1000, PROT_READ, "__NEW").unwrap();
        assert_eq!(mem.read_bytes(0x4000, 3).unwrap(), b"old");
        assert_eq!(mem.mappings().len(), 2);
        assert_eq!(mem.mappings()[0].size, 0x1000);
        assert_eq!(mem.mappings()[1].prot, PROT_READ);
        // A plain map over an occupied range still refuses.
        assert!(matches!(
            mem.map(0x4000, 0x1000, PROT_READ, "__DUP"),
            Err(MemoryError::Overlap { .. })
        ));
        assert!(matches!(
            mem.map_fixed_noreplace(0x4000, 0x1000, PROT_READ, "__DUP"),
            Err(MemoryError::Overlap { .. })
        ));
        // Misaligned and W+X are still rejected by MAP_FIXED.
        assert!(matches!(
            mem.map_fixed(0x6001, 0x1000, PROT_READ, "__BAD"),
            Err(MemoryError::Misaligned { .. })
        ));
        assert!(matches!(
            mem.map_fixed(0x6000, 0x1000, PROT_READ | PROT_WRITE | PROT_EXEC, "__BAD"),
            Err(MemoryError::WritableExecutable { .. })
        ));
    }

    #[test]
    fn protect_subrange_splits_mapping() {
        let mut mem = GuestMemory::new();
        mem.map(0x8000, 0x3000, PROT_READ | PROT_WRITE, "__DATA").unwrap();
        mem.protect_subrange(0x9000, 0x1000, PROT_READ).unwrap();
        assert_eq!(mem.mappings().len(), 3);
        assert_eq!(mem.mappings()[0].size, 0x1000);
        assert_eq!(mem.mappings()[0].prot, PROT_READ | PROT_WRITE);
        assert_eq!(mem.mappings()[1].addr.0, 0x9000);
        assert_eq!(mem.mappings()[1].prot, PROT_READ);
        assert_eq!(mem.mappings()[2].addr.0, 0xa000);
        assert_eq!(mem.mappings()[2].prot, PROT_READ | PROT_WRITE);
        // Bytes survive the split.
        mem.write_bytes(0x8000, b"ab").unwrap();
        assert_eq!(mem.read_bytes(0x8000, 2).unwrap(), b"ab");
        // A whole-mapping subrange does not split.
        mem.protect_subrange(0x9000, 0x1000, PROT_READ | PROT_WRITE).unwrap();
        assert_eq!(mem.mappings().len(), 3);
        // Ranges spanning mappings or outside any mapping fail.
        assert!(matches!(
            mem.protect_subrange(0x8f00, 0x200, PROT_READ),
            Err(MemoryError::NotMapped { .. })
        ));
        assert!(matches!(
            mem.protect_subrange(0xf000, 0x1000, PROT_READ),
            Err(MemoryError::NotMapped { .. })
        ));
        assert!(matches!(
            mem.protect_subrange(0x9000, 0x1000, PROT_READ | PROT_WRITE | PROT_EXEC),
            Err(MemoryError::WritableExecutable { .. })
        ));
    }

    #[test]
    fn map_file_shared_writes_through_and_private_needs_msync() {
        let file = Rc::new(RefCell::new(vec![21u8, 0, 0, 0]));
        let mut mem = GuestMemory::new();
        mem.map_file(0x10000, file.clone(), 0, 4, PROT_READ | PROT_WRITE, "__FILE", true)
            .unwrap();
        assert_eq!(mem.read_bytes(0x10000, 1).unwrap(), vec![21]);
        mem.write_bytes(0x10000, &[42]).unwrap();
        assert_eq!(file.borrow()[0], 42);

        // A private mapping does not write through; msync flushes.
        let file2 = Rc::new(RefCell::new(vec![7u8, 0, 0, 0]));
        mem.map_file(0x20000, file2.clone(), 0, 4, PROT_READ | PROT_WRITE, "__FILE2", false)
            .unwrap();
        mem.write_bytes(0x20000, &[9]).unwrap();
        assert_eq!(file2.borrow()[0], 7);
        mem.msync(0x20000, 4).unwrap();
        assert_eq!(file2.borrow()[0], 9);
        assert!(matches!(
            mem.msync(0x30000, 4),
            Err(MemoryError::NotMapped { .. })
        ));
        // Offset past the end of the file is a typed error.
        assert!(matches!(
            mem.map_file(0x30000, file2.clone(), 3, 4, PROT_READ, "__BAD", false),
            Err(MemoryError::FileRangeOutOfBounds { .. })
        ));
    }

    #[test]
    fn real_mapping_file_backed_shared_and_private() {
        let dir = std::env::temp_dir().join("ios-runtime-m29-filemap");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("data.bin");
        std::fs::write(&path, [21u8, 0, 0, 0]).unwrap();

        // MAP_SHARED: a write through the mapping lands in the file.
        {
            let file = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&path)
                .unwrap();
            let mut mapping =
                RealMapping::new_file_backed(&file, 0, 4, PROT_READ | PROT_WRITE, true)
                    .unwrap();
            assert_eq!(mapping.as_slice()[0], 21);
            mapping.as_mut_slice()[0] = 42;
        }
        assert_eq!(std::fs::read(&path).unwrap()[0], 42);

        // MAP_PRIVATE: a write stays in the mapping.
        std::fs::write(&path, [21u8, 0, 0, 0]).unwrap();
        {
            let file = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&path)
                .unwrap();
            let mut mapping =
                RealMapping::new_file_backed(&file, 0, 4, PROT_READ | PROT_WRITE, false)
                    .unwrap();
            mapping.as_mut_slice()[0] = 99;
            assert_eq!(mapping.as_slice()[0], 99);
        }
        assert_eq!(std::fs::read(&path).unwrap()[0], 21);

        // A non-page-aligned offset is rejected.
        let file = std::fs::File::open(&path).unwrap();
        assert!(matches!(
            RealMapping::new_file_backed(&file, 1, 4, PROT_READ, false),
            Err(MemoryError::Misaligned { .. })
        ));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn real_mapping_protect_range_changes_only_the_subrange() {
        let mut mapping = RealMapping::new_stack(8192).unwrap();
        mapping.as_mut_slice()[0] = 0x11;
        mapping.as_mut_slice()[4096] = 0x22;
        mapping.protect_range(4096, 4096, PROT_READ).unwrap();
        // The first page is still writable.
        mapping.as_mut_slice()[0] = 0x33;
        assert_eq!(mapping.as_slice()[0], 0x33);
        assert_eq!(mapping.as_slice()[4096], 0x22);
        assert!(matches!(
            mapping.protect_range(0, 4096, PROT_READ | PROT_WRITE | PROT_EXEC),
            Err(MemoryError::WritableExecutable { .. })
        ));
        assert!(matches!(
            mapping.protect_range(1, 4096, PROT_READ),
            Err(MemoryError::InvalidRange { .. })
        ));
        assert!(matches!(
            mapping.protect_range(8192, 4096, PROT_READ),
            Err(MemoryError::OutOfBounds { .. })
        ));
    }

    #[test]
    fn host_granule_sanitizes_sysconf_values() {
        assert_eq!(sanitize_host_granule(4096), 4096);
        assert_eq!(sanitize_host_granule(16384), 16384);
        assert_eq!(sanitize_host_granule(8192), 8192);
        assert_eq!(sanitize_host_granule(0), FALLBACK_HOST_GRANULE);
        assert_eq!(sanitize_host_granule(-1), FALLBACK_HOST_GRANULE);
        assert_eq!(sanitize_host_granule(5000), FALLBACK_HOST_GRANULE);
        assert_eq!(valid_granule(0), FALLBACK_HOST_GRANULE);
        assert_eq!(valid_granule(12288), FALLBACK_HOST_GRANULE);
    }

    #[test]
    fn production_host_granule_equals_sysconf() {
        let raw = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        assert_eq!(host_granule(), sanitize_host_granule(raw as i64));
        assert!(host_granule().is_power_of_two());
    }

    #[test]
    fn granule_rounding_matrix_4096_and_16384() {
        // mmap lengths round up to the granule.
        assert_eq!(granule_align_up(1, 4096), Some(4096));
        assert_eq!(granule_align_up(4096, 4096), Some(4096));
        assert_eq!(granule_align_up(4097, 4096), Some(8192));
        assert_eq!(granule_align_up(1, 16384), Some(16384));
        assert_eq!(granule_align_up(4096, 16384), Some(16384));
        assert_eq!(granule_align_up(16384, 16384), Some(16384));
        assert_eq!(granule_align_up(16385, 16384), Some(32768));
        assert_eq!(granule_align_up(usize::MAX, 16384), None);
        // Sub-granule ranges round outward to granule
        // boundaries: the exact mprotect/munmap arguments.
        let base = 0x1_0000_0000usize;
        assert_eq!(round_host_range(base + 4096, 4096, 16384), Some((base, 16384)));
        assert_eq!(round_host_range(base + 8192, 8192, 16384), Some((base, 16384)));
        assert_eq!(
            round_host_range(base + 16384, 4096, 16384),
            Some((base + 16384, 16384))
        );
        assert_eq!(round_host_range(base, 16384, 16384), Some((base, 16384)));
        assert_eq!(
            round_host_range(base + 4096, 4096, 4096),
            Some((base + 4096, 4096))
        );
        assert_eq!(round_host_range(base, 0, 16384), None);
        // The clamped seam never unmaps or protects outside
        // the rounded range: a partial-granule range in the
        // second granule rounds to that granule exactly, and
        // a range at the mapping tail stops at the mapping
        // end.
        assert_eq!(
            host_range_within(base, 32768, base + 20000, 4096, 16384),
            Some((base + 16384, 16384))
        );
        assert_eq!(
            host_range_within(base, 16384, base + 4096, 4096, 16384),
            Some((base, 16384))
        );
        assert_eq!(
            host_range_within(base, 32768, base + 28672, 4096, 16384),
            Some((base + 16384, 16384))
        );
        // Whole-mapping range is the identity (the drop path).
        assert_eq!(
            host_range_within(base, 32768, base, 32768, 16384),
            Some((base, 32768))
        );
        assert_eq!(
            host_range_within(base, 8192, base, 8192, 4096),
            Some((base, 8192))
        );
    }

    #[test]
    fn forced_granule_mappings_round_host_lengths() {
        for (granule, want_host_len) in [(4096usize, 4096usize), (16384, 16384)] {
            let mapping =
                RealMapping::new_with_prot_granule(&[1, 2, 3], PROT_READ | PROT_WRITE, granule)
                    .unwrap();
            assert_eq!(mapping.granule(), granule);
            // Exposed length keeps model granularity; the host
            // length rounds to the granule.
            assert_eq!(mapping.len(), 4096);
            assert_eq!(mapping.host_len(), want_host_len);
            assert_eq!(mapping.host_len() % granule, 0);
            assert_eq!(&mapping.as_slice()[..3], &[1, 2, 3]);
            assert_eq!(mapping.base_ptr(), mapping.as_ptr());
        }
        // A two-model-page stack under a 16384 granule: host
        // length one granule, exposed length unchanged.
        let stack = RealMapping::new_stack_granule(8192, 16384).unwrap();
        assert_eq!(stack.len(), 8192);
        assert_eq!(stack.host_len(), 16384);
    }

    #[test]
    fn forced_granule_protect_range_applies_to_whole_granule() {
        // Granule 16384 over an 8192-byte model mapping: a
        // protect of the second model page rounds outward to
        // the whole granule. Assert the exact seam arguments,
        // then run the real call and restore writability.
        let mut mapping = RealMapping::new_stack_granule(8192, 16384).unwrap();
        mapping.as_mut_slice()[0] = 0x11;
        mapping.as_mut_slice()[4096] = 0x22;
        let base = mapping.base_ptr() as usize;
        let (maddr, mlen) =
            host_range_within(base, mapping.host_len(), base + 4096, 4096, 16384).unwrap();
        // Base may be only host-page aligned under a forced
        // granule (mmap under qemu returns 4K-aligned bases
        // at any granule offset). The seam rounds the
        // requested range outward to granule boundaries and
        // clamps to the mapping: the result starts at the
        // granule floor of the request or the mapping base,
        // whichever is later, and covers the whole request.
        let floor = (base + 4096) & !(16384 - 1);
        assert_eq!(maddr, floor.max(base));
        assert!(maddr <= base + 4096);
        assert!(maddr + mlen >= base + 8192);
        assert!(maddr + mlen <= base + mapping.host_len());
        mapping.protect_range(4096, 4096, PROT_READ).unwrap();
        assert_eq!(mapping.as_slice()[0], 0x11);
        assert_eq!(mapping.as_slice()[4096], 0x22);
        mapping.protect(PROT_READ | PROT_WRITE).unwrap();
        mapping.as_mut_slice()[4096] = 0x33;
        assert_eq!(mapping.as_slice()[4096], 0x33);
        // Granule 4096 keeps subrange precision.
        let mut mapping4k = RealMapping::new_stack_granule(8192, 4096).unwrap();
        mapping4k.protect_range(4096, 4096, PROT_READ).unwrap();
        mapping4k.as_mut_slice()[0] = 0x44;
        assert_eq!(mapping4k.as_slice()[0], 0x44);
    }

    #[test]
    fn forced_granule_fixed_rejects_sub_granule_address() {
        let bytes = [0x40u8, 0x05, 0x80, 0xd2];
        // 4096-aligned but not 16384-aligned: rejected under
        // a 16384 granule before any host call.
        assert!(matches!(
            RealMapping::new_fixed_granule(&bytes, 0x0000_7100_0000_1000, PROT_READ, 16384),
            Err(MemoryError::Misaligned { .. })
        ));
        // The same address is model aligned, so a 4096
        // granule accepts it as far as alignment goes; it
        // then maps for real at a free high address.
        let mapping =
            RealMapping::new_fixed_granule(&bytes, 0x0000_7100_0000_1000, PROT_READ, 4096)
                .unwrap();
        assert_eq!(mapping.as_ptr() as u64, 0x0000_7100_0000_1000);
        assert_eq!(&mapping.as_slice()[..4], &bytes);
        drop(mapping);
    }

    #[test]
    fn forced_granule_file_backed_maps_from_granule_floor() {
        use std::io::{Seek, SeekFrom, Write};
        let mut file = tempfile_file();
        let mut data = vec![0u8; 32768];
        for (i, b) in data.iter_mut().enumerate() {
            *b = (i / 4096) as u8;
        }
        file.write_all(&data).unwrap();
        file.seek(SeekFrom::Start(0)).unwrap();
        // Offset 4096 is inside the first 16384 granule: the
        // host mapping starts at file offset 0 and the
        // exposed pointer sits 4096 bytes in.
        let mapping = RealMapping::new_file_backed_granule(
            &file,
            4096,
            4096,
            PROT_READ,
            false,
            16384,
        )
        .unwrap();
        assert_eq!(mapping.len(), 4096);
        assert_eq!(mapping.host_len(), 16384);
        assert_eq!(mapping.as_ptr() as usize - mapping.base_ptr() as usize, 4096);
        assert!(mapping.as_slice().iter().all(|&b| b == 1));
        // Granule 4096 maps the offset directly.
        let mapping4k =
            RealMapping::new_file_backed_granule(&file, 4096, 4096, PROT_READ, false, 4096)
                .unwrap();
        assert_eq!(mapping4k.host_len(), 4096);
        assert_eq!(mapping4k.as_ptr(), mapping4k.base_ptr());
        assert!(mapping4k.as_slice().iter().all(|&b| b == 1));
    }

    fn tempfile_file() -> std::fs::File {
        let path = std::env::temp_dir().join(format!(
            "guest-memory-granule-test-{}.bin",
            std::process::id()
        ));
        std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(path)
            .unwrap()
    }

    #[test]
    fn brk_sbrk_move_the_heap_break_and_alloc_follows_it() {
        let mut mem = GuestMemory::new();
        assert_eq!(mem.heap_break(), HEAP_BASE);
        assert_eq!(mem.sbrk(21 * 4096).unwrap(), HEAP_BASE);
        assert_eq!(mem.heap_break(), HEAP_BASE + 21 * 4096);
        assert_eq!(mem.sbrk(0).unwrap(), HEAP_BASE + 21 * 4096);
        assert_eq!(mem.brk(HEAP_BASE + 4096).unwrap(), HEAP_BASE + 4096);
        assert_eq!(mem.heap_break(), HEAP_BASE + 4096);
        // A negative sbrk shrinks the break, never below the base.
        assert_eq!(mem.sbrk(-4096).unwrap(), HEAP_BASE + 4096);
        assert_eq!(mem.heap_break(), HEAP_BASE);
        assert!(mem.sbrk(-4096).is_err());
        assert!(mem.brk(HEAP_BASE - 4096).is_err());
        // The bump allocator never hands out an address below
        // the break: after sbrk moved it, alloc starts there.
        let mut fresh = GuestMemory::new();
        fresh.sbrk(4096).unwrap();
        let addr = fresh.alloc(4096, PROT_READ, "__brk").unwrap();
        assert_eq!(addr.0, HEAP_BASE + 4096);
    }

    #[test]
    fn madvise_records_advice_and_rejects_bad_ranges() {
        let mut mem = GuestMemory::new();
        let addr = mem.alloc(8192, PROT_READ | PROT_WRITE, "__data").unwrap();
        mem.madvise(addr.0, 8192, MADV_WILLNEED).unwrap();
        mem.madvise(addr.0, 4096, MADV_DONTNEED).unwrap();
        assert_eq!(
            mem.madvise_log(),
            &[
                (addr.0, 8192, MADV_WILLNEED),
                (addr.0, 4096, MADV_DONTNEED),
            ]
        );
        assert!(matches!(
            mem.madvise(addr.0, 4096, 99),
            Err(MemoryError::InvalidAdvice(99))
        ));
        assert!(matches!(
            mem.madvise(addr.0 + 1, 4096, MADV_NORMAL),
            Err(MemoryError::Misaligned { .. })
        ));
        assert!(matches!(
            mem.madvise(0x5000, 4096, MADV_NORMAL),
            Err(MemoryError::NotMapped { .. })
        ));
        assert!(matches!(
            mem.madvise(addr.0, 0x10000, MADV_NORMAL),
            Err(MemoryError::NotMapped { .. })
        ));
    }

    #[test]
    fn mincore_reports_resident_pages_and_fails_unmapped() {
        // XNU semantics (round 19 oracle): no address is
        // refused, an unmapped page reads 0x80, each
        // page is judged by itself, zero length is not
        // an error, and a wrapping range is EINVAL.
        let mut mem = GuestMemory::new();
        let addr = mem.alloc(8192, PROT_READ, "__data").unwrap();
        assert_eq!(mem.mincore(addr.0, 8192).unwrap(), vec![1, 1]);
        assert_eq!(mem.mincore(addr.0, 4097).unwrap(), vec![1, 1]);
        // A range running past the mapping still
        // reports the mapped pages; the rest read 0x80.
        let wide = mem.mincore(addr.0, 0x10000).unwrap();
        assert_eq!(&wide[..2], &[1, 1]);
        assert!(wide[2..].iter().all(|b| *b == 0x80));
        assert_eq!(mem.mincore(0x5000, 4096).unwrap(), vec![0x80]);
        assert_eq!(mem.mincore(addr.0, 0).unwrap(), Vec::<u8>::new());
        // A range whose end wraps by length, and one
        // whose page rounding wraps, are both EINVAL.
        assert!(matches!(
            mem.mincore(u64::MAX - 0x100, 0x1000),
            Err(MemoryError::InvalidRange { .. })
        ));
        assert!(matches!(
            mem.mincore(u64::MAX - 0x100, 0x100),
            Err(MemoryError::InvalidRange { .. })
        ));
        // An unaligned start judges the page it sits in.
        assert_eq!(mem.mincore(addr.0 + 0x800, 0x1000).unwrap(), vec![1, 1]);
    }

    #[test]
    fn mmap_flags_parse_each_flag_and_reject_bad_words() {
        // Every flag in the round 4 list parses.
        let flags = parse_mmap_flags(
            MAP_SHARED
                | MAP_ANON
                | MAP_FIXED
                | MAP_NORESERVE
                | MAP_LOCKED
                | MAP_GROWSDOWN
                | MAP_HUGETLB
                | MAP_STACK,
        )
        .unwrap();
        assert!(flags.shared);
        assert!(flags.fixed);
        assert!(flags.anon);
        assert!(flags.noreserve);
        assert!(flags.locked);
        assert!(flags.growsdown);
        assert!(flags.hugetlb);
        assert!(flags.stack);
        assert!(!flags.fixed_noreplace);
        assert!(!flags.is_32bit);
        // MAP_FIXED_NOREPLACE parses on its own.
        let noreplace =
            parse_mmap_flags(MAP_PRIVATE | MAP_ANON | MAP_FIXED_NOREPLACE_U32).unwrap();
        assert!(noreplace.fixed_noreplace);
        assert!(!noreplace.fixed);
        // 0x8000 reads as both Darwin MAP_32BIT and Linux
        // MAP_POPULATE: the two fields always agree.
        let bit32 = parse_mmap_flags(MAP_PRIVATE | MAP_ANON | MAP_32BIT).unwrap();
        assert!(bit32.is_32bit);
        assert!(bit32.populate);
        let populate =
            parse_mmap_flags(MAP_PRIVATE | MAP_ANON | MAP_POPULATE).unwrap();
        assert!(populate.is_32bit);
        // Shared and private together, neither, fixed with
        // fixed_noreplace, and unknown bits are all rejected.
        assert!(parse_mmap_flags(MAP_SHARED | MAP_PRIVATE | MAP_ANON).is_err());
        assert!(parse_mmap_flags(MAP_ANON).is_err());
        assert!(parse_mmap_flags(
            MAP_PRIVATE | MAP_ANON | MAP_FIXED | MAP_FIXED_NOREPLACE_U32
        )
        .is_err());
        assert!(parse_mmap_flags(MAP_PRIVATE | MAP_ANON | 0x4000).is_err());
    }

    #[test]
    fn mremap_shrinks_grows_in_place_and_moves() {
        let mut mem = GuestMemory::new();
        let addr = mem.alloc(0x2000, PROT_READ | PROT_WRITE, "__data").unwrap();
        mem.write_bytes(addr.0, b"hello world").unwrap();
        // Shrink in place.
        let shrunk = mem
            .mremap(addr.0, 0x2000, 0x1000, 0, 0)
            .unwrap();
        assert_eq!(shrunk.0, addr.0);
        assert_eq!(mem.find_mapping(addr.0).unwrap().size, 0x1000);
        assert_eq!(mem.read_bytes(addr.0, 11).unwrap(), b"hello world");
        // Grow in place: the pages after are free.
        let grown = mem.mremap(addr.0, 0x1000, 0x3000, 0, 0).unwrap();
        assert_eq!(grown.0, addr.0);
        assert_eq!(mem.find_mapping(addr.0).unwrap().size, 0x3000);
        assert_eq!(mem.read_bytes(addr.0, 11).unwrap(), b"hello world");
        // Grow with MAYMOVE copies the bytes to fresh space.
        let moved = mem
            .mremap(addr.0, 0x3000, 0x4000, MREMAP_MAYMOVE, 0)
            .unwrap();
        assert_ne!(moved.0, addr.0);
        assert!(mem.find_mapping(addr.0).is_none());
        assert_eq!(mem.find_mapping(moved.0).unwrap().size, 0x4000);
        assert_eq!(mem.read_bytes(moved.0, 11).unwrap(), b"hello world");
        // Fixed move to an exact address.
        let fixed = mem
            .mremap(moved.0, 0x4000, 0x2000, MREMAP_MAYMOVE | MREMAP_FIXED, 0x5000)
            .unwrap();
        assert_eq!(fixed.0, 0x5000);
        assert!(mem.find_mapping(moved.0).is_none());
        assert_eq!(mem.read_bytes(0x5000, 11).unwrap(), b"hello world");
        // FIXED without MAYMOVE is rejected.
        assert!(matches!(
            mem.mremap(0x5000, 0x2000, 0x3000, MREMAP_FIXED, 0x9000),
            Err(MemoryError::InvalidFlags(_))
        ));
        // An unmapped source is rejected.
        assert!(matches!(
            mem.mremap(0x9000, 0x1000, 0x2000, MREMAP_MAYMOVE, 0),
            Err(MemoryError::NotMapped { .. })
        ));
        // Growing in place fails when the next page is taken.
        let first = mem.alloc(0x1000, PROT_READ, "__a").unwrap();
        let _second = mem.alloc(0x1000, PROT_READ, "__b").unwrap();
        assert!(matches!(
            mem.mremap(first.0, 0x1000, 0x2000, 0, 0),
            Err(MemoryError::Overlap { .. })
        ));
    }

    #[test]
    fn mlock_munlock_and_mlockall_track_ranges() {
        let mut mem = GuestMemory::new();
        let a = mem.alloc(0x2000, PROT_READ | PROT_WRITE, "__a").unwrap();
        let b = mem.alloc(0x1000, PROT_READ | PROT_WRITE, "__b").unwrap();
        // Locking an unmapped page fails.
        assert!(mem.mlock(0x9000, 0x1000).is_err());
        mem.mlock(a.0, 0x1000).unwrap();
        assert!(mem.is_locked(a.0));
        assert!(!mem.is_locked(a.0 + 0x1000));
        // Adjacent locks merge into one range.
        mem.mlock(a.0 + 0x1000, 0x1000).unwrap();
        assert_eq!(mem.locked_ranges(), &[(a.0, 0x2000)]);
        // Unlocking the middle splits the range.
        mem.munlock(a.0 + 0x1000, 0x1000).unwrap();
        assert_eq!(
            mem.locked_ranges(),
            &[(a.0, 0x1000)]
        );
        assert!(!mem.is_locked(a.0 + 0x1000));
        // mlockall(MCL_CURRENT) locks every current mapping.
        mem.mlockall(MCL_CURRENT).unwrap();
        assert!(mem.is_locked(a.0));
        assert!(mem.is_locked(b.0));
        // mlockall(MCL_FUTURE) locks mappings created afterwards.
        mem.munlockall();
        assert!(mem.locked_ranges().is_empty());
        mem.mlockall(MCL_FUTURE).unwrap();
        assert!(mem.lock_future());
        let c = mem.alloc(0x1000, PROT_READ, "__c").unwrap();
        assert!(mem.is_locked(c.0));
        // Unmapping drops the lock.
        mem.unmap(c.0).unwrap();
        assert!(!mem.is_locked(c.0));
        // No flags, and unknown flags, are rejected.
        assert!(mem.mlockall(0).is_err());
        assert!(mem.mlockall(0x4).is_err());
        mem.munlockall();
        assert!(!mem.lock_future());
    }

    #[test]
    fn exec_mapping_maps_and_allocates_but_never_wx() {
        let mut mem = GuestMemory::new();
        // An executable mapping in the model: readable code, not
        // writable. This is the mapping a JIT or dyld text page
        // gets; the real `mmap` step is still to be wired.
        let addr = mem
            .map(0x2000, 0x1000, PROT_READ | PROT_EXEC, "__TEXT")
            .unwrap();
        assert_eq!(addr.0, 0x2000);
        assert_eq!(mem.find_mapping(0x2000).unwrap().prot, PROT_READ | PROT_EXEC);
        mem.protect(0x2000, 0x1000, PROT_READ | PROT_EXEC).unwrap();
        let exec = mem.alloc(0x1000, PROT_READ | PROT_EXEC, "__code").unwrap();
        assert_eq!(mem.find_mapping(exec.0).unwrap().prot, PROT_READ | PROT_EXEC);
        assert!(matches!(
            mem.map(0x4000, 0x1000, PROT_READ | PROT_WRITE | PROT_EXEC, "__BAD"),
            Err(MemoryError::WritableExecutable { .. })
        ));
        assert!(matches!(
            mem.alloc(0x1000, PROT_WRITE | PROT_EXEC, "__BAD"),
            Err(MemoryError::WritableExecutable { .. })
        ));
    }

    #[test]
    fn split_merge_dontneed_and_grow_down() {
        let mut mem = GuestMemory::new();
        let base = 0x10000u64;
        mem.map(base, 0x4000, PROT_READ | PROT_WRITE, "__data")
            .unwrap();
        mem.write_bytes(base, b"hello world").unwrap();
        mem.write_bytes(base + 0x2000, b"second half").unwrap();
        // Split at the halfway page: bytes stay with their halves.
        let (low, high) = mem.split_mapping(base, base + 0x2000).unwrap();
        assert_eq!((low.0, high.0), (base, base + 0x2000));
        assert_eq!(mem.read_bytes(base, 11).unwrap(), b"hello world");
        assert_eq!(
            mem.read_bytes(base + 0x2000, 11).unwrap(),
            b"second half"
        );
        assert_eq!(mem.mappings().len(), 2);
        // Merge puts it back together.
        assert_eq!(mem.merge_mappings(base).unwrap().0, base);
        assert_eq!(mem.mappings().len(), 1);
        assert_eq!(mem.find_mapping(base).unwrap().size, 0x4000);
        assert_eq!(
            mem.read_bytes(base + 0x2000, 11).unwrap(),
            b"second half"
        );
        // MADV_DONTNEED zeroes the range.
        mem.madvise_dontneed(base, 0x1000).unwrap();
        assert_eq!(mem.read_bytes(base, 11).unwrap(), vec![0u8; 11]);
        assert_eq!(
            mem.read_bytes(base + 0x2000, 11).unwrap(),
            b"second half"
        );
        assert_eq!(mem.madvise_log().last(), Some(&(base, 0x1000, MADV_DONTNEED)));
        // MADV_FREE only records.
        mem.madvise_free(base + 0x1000, 0x1000).unwrap();
        assert_eq!(mem.madvise_log().last(), Some(&(base + 0x1000, 0x1000, MADV_FREE)));
        // A grow-down stack extends toward lower addresses.
        let stack = mem
            .map_growsdown(0x20000, 0x1000, PROT_READ | PROT_WRITE, "__stack")
            .unwrap();
        let grown = mem.grow_down(stack.0, 0x1000).unwrap();
        assert_eq!(grown.0, 0x1f000);
        assert_eq!(mem.find_mapping(0x1f000).unwrap().size, 0x2000);
        assert_eq!(mem.read_bytes(0x1f000, 8).unwrap(), vec![0u8; 8]);
        // Stats and validation.
        let (count, total, locked) = mem.mapping_stats();
        assert_eq!(count, 2);
        assert_eq!(total, 0x4000 + 0x2000);
        assert_eq!(locked, 0);
        assert!(mem.validate_range(base, 0x4000));
        assert!(!mem.validate_range(base, 0x5000));
        assert!(!mem.validate_range(0x9000, 0x1000));
        assert!(!mem.validate_range(base, 0));
        // Splitting at an edge or outside the mapping fails.
        assert!(mem.split_mapping(base, base).is_err());
        assert!(mem.split_mapping(base, base + 0x4000).is_err());
        assert!(mem.split_mapping(0x9000, 0x9800).is_err());
        // Merging with nothing adjacent fails.
        assert!(mem.merge_mappings(0x1f000).is_err());
    }
}
