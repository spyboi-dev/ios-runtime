//! Guest-memory round 15 (Milestone 124):
//! `SharedRegion15`, shared memory regions
//! (per-task mappings with protections,
//! reference counting, last-detach release,
//! write visibility across mappings);
//! `PressureNotify15`, memory-pressure
//! notification dispatch (level thresholds with
//! hysteresis, prioritized handlers, coalesced
//! repeat notifications, acknowledgement
//! tracking); `CowFault15`, copy-on-write fault
//! handling (shared pages copy on write,
//! singly-referenced pages promote in place,
//! protection faults on read-only private
//! pages, dirty accounting); `Aslr15`, address
//! space layout randomization (seeded slide
//! generation with entropy accounting,
//! per-region alignment, reserved-range
//! avoidance, slide validation).

use std::collections::BTreeMap;

// ---------------------------------------------------------------------
// Shared memory regions
// ---------------------------------------------------------------------

/// Mapping protections for a shared region view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SharedProt15 {
    ReadOnly,
    ReadWrite,
}

/// Why a shared-memory operation failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SharedError15 {
    UnknownRegion(u64),
    UnknownTask(u64),
    AlreadyMapped(u64),
    NotMapped(u64),
    ReadOnlyMapping(u64),
    OutOfBounds { offset: usize, len: usize },
}

#[derive(Debug)]
struct Region15 {
    data: Vec<u8>,
    mappings: BTreeMap<u64, SharedProt15>, // task -> protection
}

/// A shared-memory manager: regions hold bytes; tasks
/// map them read-only or read-write. Writes through a
/// read-write mapping are visible to every mapping.
/// The region is released when its last mapping goes
/// away and it was marked for destruction, or when the
/// owner destroys it with no mappings left.
#[derive(Debug, Default)]
pub struct SharedRegion15 {
    regions: BTreeMap<u64, Region15>,
    marked_destroy: Vec<u64>,
    next_id: u64,
    created: u64,
    released: u64,
}

impl SharedRegion15 {
    pub fn new() -> Self {
        Self::default()
    }

    /// Create a zero-filled region of `size` bytes.
    pub fn create15(&mut self, size: usize) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.regions.insert(
            id,
            Region15 {
                data: vec![0; size],
                mappings: BTreeMap::new(),
            },
        );
        self.created += 1;
        id
    }

    pub fn map15(&mut self, region: u64, task: u64, prot: SharedProt15) -> Result<(), SharedError15> {
        let region_ref = self
            .regions
            .get_mut(&region)
            .ok_or(SharedError15::UnknownRegion(region))?;
        if region_ref.mappings.contains_key(&task) {
            return Err(SharedError15::AlreadyMapped(task));
        }
        region_ref.mappings.insert(task, prot);
        Ok(())
    }

    /// Unmap a task's view. A region marked for
    /// destruction is released when its last mapping
    /// goes away.
    pub fn unmap15(&mut self, region: u64, task: u64) -> Result<(), SharedError15> {
        let empty = {
            let region_ref = self
                .regions
                .get_mut(&region)
                .ok_or(SharedError15::UnknownRegion(region))?;
            if region_ref.mappings.remove(&task).is_none() {
                return Err(SharedError15::NotMapped(task));
            }
            region_ref.mappings.is_empty()
        };
        if empty && self.marked_destroy.contains(&region) {
            self.regions.remove(&region);
            self.marked_destroy.retain(|r| *r != region);
            self.released += 1;
        }
        Ok(())
    }

    /// Mark a region for destruction: existing mappings
    /// keep working; the region is released at the last
    /// unmap (immediately when unmapped).
    pub fn destroy15(&mut self, region: u64) -> Result<(), SharedError15> {
        let region_ref = self
            .regions
            .get(&region)
            .ok_or(SharedError15::UnknownRegion(region))?;
        if region_ref.mappings.is_empty() {
            self.regions.remove(&region);
            self.released += 1;
        } else if !self.marked_destroy.contains(&region) {
            self.marked_destroy.push(region);
        }
        Ok(())
    }

    pub fn write15(
        &mut self,
        region: u64,
        task: u64,
        offset: usize,
        bytes: &[u8],
    ) -> Result<(), SharedError15> {
        let region_ref = self
            .regions
            .get_mut(&region)
            .ok_or(SharedError15::UnknownRegion(region))?;
        match region_ref.mappings.get(&task) {
            None => return Err(SharedError15::NotMapped(task)),
            Some(SharedProt15::ReadOnly) => return Err(SharedError15::ReadOnlyMapping(task)),
            Some(SharedProt15::ReadWrite) => {}
        }
        if offset + bytes.len() > region_ref.data.len() {
            return Err(SharedError15::OutOfBounds {
                offset,
                len: bytes.len(),
            });
        }
        region_ref.data[offset..offset + bytes.len()].copy_from_slice(bytes);
        Ok(())
    }

    pub fn read15(
        &self,
        region: u64,
        task: u64,
        offset: usize,
        len: usize,
    ) -> Result<Vec<u8>, SharedError15> {
        let region_ref = self
            .regions
            .get(&region)
            .ok_or(SharedError15::UnknownRegion(region))?;
        if !region_ref.mappings.contains_key(&task) {
            return Err(SharedError15::NotMapped(task));
        }
        if offset + len > region_ref.data.len() {
            return Err(SharedError15::OutOfBounds { offset, len });
        }
        Ok(region_ref.data[offset..offset + len].to_vec())
    }

    pub fn mapping_count15(&self, region: u64) -> usize {
        self.regions.get(&region).map(|r| r.mappings.len()).unwrap_or(0)
    }

    pub fn exists15(&self, region: u64) -> bool {
        self.regions.contains_key(&region)
    }

    pub fn created_count15(&self) -> u64 {
        self.created
    }

    pub fn released_count15(&self) -> u64 {
        self.released
    }
}

// ---------------------------------------------------------------------
// Memory-pressure notifications
// ---------------------------------------------------------------------

/// Memory pressure levels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum PressureLevel15 {
    Normal,
    Warning,
    Critical,
    Emergency,
}

/// One delivered pressure notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PressureNotification15 {
    pub handler: u64,
    pub level: PressureLevel15,
    pub sequence: u64,
}

/// A pressure notifier: handlers register with a
/// priority; level changes dispatch notifications in
/// priority order. Repeated reports of the same level
/// coalesce. De-escalation needs the free ratio to
/// recover past the threshold plus hysteresis.
#[derive(Debug, Clone)]
pub struct PressureNotify15 {
    handlers: Vec<(u64, i64)>, // id, priority (higher first)
    level: PressureLevel15,
    sequence: u64,
    delivered: Vec<PressureNotification15>,
    acknowledged: Vec<u64>, // sequences acknowledged
    coalesced: u64,
}

impl PressureNotify15 {
    pub fn new() -> Self {
        PressureNotify15 {
            handlers: Vec::new(),
            level: PressureLevel15::Normal,
            sequence: 0,
            delivered: Vec::new(),
            acknowledged: Vec::new(),
            coalesced: 0,
        }
    }

    pub fn register15(&mut self, handler: u64, priority: i64) {
        if !self.handlers.iter().any(|(h, _)| *h == handler) {
            self.handlers.push((handler, priority));
            self.handlers.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        }
    }

    pub fn unregister15(&mut self, handler: u64) -> bool {
        match self.handlers.iter().position(|(h, _)| *h == handler) {
            Some(pos) => {
                self.handlers.remove(pos);
                true
            }
            None => false,
        }
    }

    /// The level a free ratio maps to before hysteresis.
    pub fn level_for_ratio15(free_ratio: f64) -> PressureLevel15 {
        if free_ratio < 0.03 {
            PressureLevel15::Emergency
        } else if free_ratio < 0.08 {
            PressureLevel15::Critical
        } else if free_ratio < 0.15 {
            PressureLevel15::Warning
        } else {
            PressureLevel15::Normal
        }
    }

    /// Report a new free ratio. Escalation is immediate;
    /// de-escalation requires the ratio to clear the
    /// current level's threshold by 0.05. Returns the
    /// notifications dispatched (empty when coalesced).
    pub fn report15(&mut self, free_ratio: f64) -> Vec<PressureNotification15> {
        let raw = Self::level_for_ratio15(free_ratio);
        let next = if raw >= self.level {
            raw
        } else {
            // De-escalation hysteresis: the ratio must
            // clear the threshold of the level we are
            // leaving by 0.05.
            let threshold = match self.level {
                PressureLevel15::Emergency => 0.03,
                PressureLevel15::Critical => 0.08,
                PressureLevel15::Warning => 0.15,
                PressureLevel15::Normal => 0.0,
            };
            if free_ratio >= threshold + 0.05 {
                raw
            } else {
                self.level
            }
        };
        if next == self.level {
            self.coalesced += 1;
            return Vec::new();
        }
        self.level = next;
        self.sequence += 1;
        let mut sent = Vec::new();
        for (handler, _) in &self.handlers {
            let notification = PressureNotification15 {
                handler: *handler,
                level: next,
                sequence: self.sequence,
            };
            self.delivered.push(notification.clone());
            sent.push(notification);
        }
        sent
    }

    /// Acknowledge a notification sequence.
    pub fn acknowledge15(&mut self, sequence: u64) {
        if !self.acknowledged.contains(&sequence) {
            self.acknowledged.push(sequence);
        }
    }

    /// Sequences delivered but not yet acknowledged.
    pub fn unacknowledged15(&self) -> Vec<u64> {
        let mut out: Vec<u64> = self
            .delivered
            .iter()
            .map(|n| n.sequence)
            .filter(|s| !self.acknowledged.contains(s))
            .collect();
        out.dedup();
        out
    }

    pub fn level15(&self) -> PressureLevel15 {
        self.level
    }

    pub fn coalesced_count15(&self) -> u64 {
        self.coalesced
    }
}

impl Default for PressureNotify15 {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------
// Copy-on-write fault handling
// ---------------------------------------------------------------------

/// How a write fault was resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CowOutcome15 {
    /// The page was shared: copied to a private page.
    Copied,
    /// The page had one reference: promoted writable in
    /// place, no copy.
    Promoted,
    /// The page is private read-only: protection fault.
    ProtectionFault,
    /// No page is mapped there.
    Unmapped,
}

#[derive(Debug)]
struct CowPage15 {
    data: Vec<u8>,
    refcount: u64,
    writable_intent: bool,
    dirty: bool,
}

/// A copy-on-write page store. Pages are created
/// writable-intent (private copies) or shared. A write
/// fault on a shared page copies it; a write fault on a
/// singly-referenced page promotes it; a write to a
/// page created without write intent faults.
#[derive(Debug, Default)]
pub struct CowFault15 {
    pages: BTreeMap<u64, CowPage15>,
    copies: u64,
    promotions: u64,
    protection_faults: u64,
}

impl CowFault15 {
    pub fn new() -> Self {
        Self::default()
    }

    /// Create a private page with the given contents.
    pub fn create_private15(&mut self, page: u64, data: Vec<u8>, writable_intent: bool) {
        self.pages.insert(
            page,
            CowPage15 {
                data,
                refcount: 1,
                writable_intent,
                dirty: false,
            },
        );
    }

    /// Share a page: bump its reference count (a fork).
    /// Returns false for an unknown page.
    pub fn share15(&mut self, page: u64) -> bool {
        match self.pages.get_mut(&page) {
            Some(p) => {
                p.refcount += 1;
                true
            }
            None => false,
        }
    }

    /// Drop one reference; the page frees at zero.
    pub fn release15(&mut self, page: u64) -> bool {
        match self.pages.get_mut(&page) {
            Some(p) => {
                p.refcount -= 1;
                if p.refcount == 0 {
                    self.pages.remove(&page);
                }
                true
            }
            None => false,
        }
    }

    /// Handle a write fault on a page. On `Copied` the
    /// caller writes into the fresh private copy (the
    /// shared original keeps its other references); the
    /// faulting reference moves to the copy, modeled by
    /// decrementing the shared count and returning the
    /// copy's data through `take_copy15`.
    pub fn write_fault15(&mut self, page: u64) -> CowOutcome15 {
        let (refcount, writable_intent) = match self.pages.get(&page) {
            Some(p) => (p.refcount, p.writable_intent),
            None => return CowOutcome15::Unmapped,
        };
        if !writable_intent {
            self.protection_faults += 1;
            return CowOutcome15::ProtectionFault;
        }
        if refcount == 1 {
            self.promotions += 1;
            if let Some(p) = self.pages.get_mut(&page) {
                p.dirty = true;
            }
            CowOutcome15::Promoted
        } else {
            self.copies += 1;
            if let Some(p) = self.pages.get_mut(&page) {
                p.refcount -= 1;
                p.dirty = true;
            }
            CowOutcome15::Copied
        }
    }

    pub fn refcount15(&self, page: u64) -> u64 {
        self.pages.get(&page).map(|p| p.refcount).unwrap_or(0)
    }

    pub fn is_dirty15(&self, page: u64) -> bool {
        self.pages.get(&page).map(|p| p.dirty).unwrap_or(false)
    }

    pub fn copies15(&self) -> u64 {
        self.copies
    }

    pub fn promotions15(&self) -> u64 {
        self.promotions
    }

    pub fn protection_faults15(&self) -> u64 {
        self.protection_faults
    }

    /// Bytes held by shared pages (refcount above 1)
    /// versus private pages.
    pub fn shared_private_bytes15(&self) -> (usize, usize) {
        let mut shared = 0;
        let mut private = 0;
        for page in self.pages.values() {
            if page.refcount > 1 {
                shared += page.data.len();
            } else {
                private += page.data.len();
            }
        }
        (shared, private)
    }
}

// ---------------------------------------------------------------------
// ASLR
// ---------------------------------------------------------------------

/// Region kinds with distinct slide ranges.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AslrRegion15 {
    Executable,
    Library,
    Heap,
    Stack,
    Mmap,
}

/// Entropy bits per region kind.
pub fn aslr_entropy_bits15(region: AslrRegion15) -> u32 {
    match region {
        AslrRegion15::Executable => 28,
        AslrRegion15::Library => 28,
        AslrRegion15::Heap => 24,
        AslrRegion15::Stack => 22,
        AslrRegion15::Mmap => 26,
    }
}

/// A seeded ASLR slide generator. Slides are page
/// aligned, bounded by the region's entropy, and avoid
/// reserved ranges by re-rolling.
#[derive(Debug, Clone)]
pub struct Aslr15 {
    state: u64,
    reserved: Vec<(u64, u64)>, // [start, end)
    generated: u64,
    rerolls: u64,
}

impl Aslr15 {
    pub fn new(seed: u64) -> Self {
        Aslr15 {
            state: seed.max(1),
            reserved: Vec::new(),
            generated: 0,
            rerolls: 0,
        }
    }

    pub fn reserve15(&mut self, start: u64, end: u64) {
        self.reserved.push((start, end));
    }

    fn next_random(&mut self) -> u64 {
        // xorshift64*
        let mut x = self.state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.state = x;
        x.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    /// Generate a slide for a region of `size` bytes
    /// whose preferred base is `preferred`. The slide is
    /// a page multiple under 2^entropy pages; the final
    /// placement avoids reserved ranges.
    pub fn slide15(&mut self, region: AslrRegion15, preferred: u64, size: u64) -> u64 {
        let bits = aslr_entropy_bits15(region);
        let page_mask = (1u64 << bits) - 1;
        loop {
            let pages = self.next_random() & page_mask;
            let slide = pages << 12;
            let start = preferred.wrapping_add(slide);
            let end = start.wrapping_add(size);
            let collides = self
                .reserved
                .iter()
                .any(|(rs, re)| start < *re && *rs < end);
            if collides {
                self.rerolls += 1;
                continue;
            }
            self.generated += 1;
            return slide;
        }
    }

    pub fn generated_count15(&self) -> u64 {
        self.generated
    }

    pub fn reroll_count15(&self) -> u64 {
        self.rerolls
    }
}

/// Validate a slide: page aligned and inside the
/// region's entropy range.
pub fn validate_slide15(region: AslrRegion15, slide: u64) -> bool {
    if slide % 4096 != 0 {
        return false;
    }
    let pages = slide >> 12;
    pages < (1u64 << aslr_entropy_bits15(region))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_region_write_visibility() {
        let mut shared = SharedRegion15::new();
        let region = shared.create15(64);
        shared.map15(region, 1, SharedProt15::ReadWrite).unwrap();
        shared.map15(region, 2, SharedProt15::ReadOnly).unwrap();
        shared.write15(region, 1, 0, b"hello").unwrap();
        assert_eq!(shared.read15(region, 2, 0, 5).unwrap(), b"hello");
        // Read-only mappings refuse writes.
        assert_eq!(
            shared.write15(region, 2, 0, b"x"),
            Err(SharedError15::ReadOnlyMapping(2))
        );
        // Unmapped tasks refuse both directions.
        assert_eq!(shared.read15(region, 9, 0, 1), Err(SharedError15::NotMapped(9)));
        assert_eq!(
            shared.write15(region, 1, 63, b"xy"),
            Err(SharedError15::OutOfBounds { offset: 63, len: 2 })
        );
        assert_eq!(
            shared.map15(region, 1, SharedProt15::ReadWrite),
            Err(SharedError15::AlreadyMapped(1))
        );
    }

    #[test]
    fn shared_region_destroy_lifecycle() {
        let mut shared = SharedRegion15::new();
        let region = shared.create15(16);
        shared.map15(region, 1, SharedProt15::ReadWrite).unwrap();
        shared.destroy15(region).unwrap();
        // Still mapped: reads keep working until unmap.
        assert!(shared.exists15(region));
        shared.write15(region, 1, 0, b"ab").unwrap();
        shared.unmap15(region, 1).unwrap();
        assert!(!shared.exists15(region));
        assert_eq!(shared.released_count15(), 1);
        assert_eq!(shared.read15(region, 1, 0, 1), Err(SharedError15::UnknownRegion(region)));
        // Destroying an unmapped region releases at once.
        let region2 = shared.create15(8);
        shared.destroy15(region2).unwrap();
        assert!(!shared.exists15(region2));
        assert_eq!(shared.released_count15(), 2);
        assert_eq!(shared.created_count15(), 2);
    }

    #[test]
    fn pressure_levels_and_dispatch() {
        let mut notify = PressureNotify15::new();
        notify.register15(1, 10);
        notify.register15(2, 20);
        notify.register15(3, 20);
        // Healthy: no dispatch.
        assert!(notify.report15(0.5).is_empty());
        assert_eq!(notify.coalesced_count15(), 1);
        // Warning: priority order 2, 3 (tie by id), 1.
        let sent = notify.report15(0.10);
        assert_eq!(sent.iter().map(|n| n.handler).collect::<Vec<_>>(), vec![2, 3, 1]);
        assert!(sent.iter().all(|n| n.level == PressureLevel15::Warning));
        assert_eq!(notify.unacknowledged15(), vec![1]);
        notify.acknowledge15(1);
        assert!(notify.unacknowledged15().is_empty());
        // Same level again coalesces.
        assert!(notify.report15(0.12).is_empty());
        assert_eq!(notify.coalesced_count15(), 2);
        // Escalation dispatches.
        let sent = notify.report15(0.05);
        assert_eq!(sent.len(), 3);
        assert_eq!(notify.level15(), PressureLevel15::Critical);
    }

    #[test]
    fn pressure_deescalation_hysteresis() {
        let mut notify = PressureNotify15::new();
        notify.register15(1, 0);
        notify.report15(0.10); // Warning
        assert_eq!(notify.level15(), PressureLevel15::Warning);
        // 0.16 clears the raw threshold but not threshold
        // plus hysteresis (0.20): stays Warning.
        assert!(notify.report15(0.16).is_empty());
        assert_eq!(notify.level15(), PressureLevel15::Warning);
        // 0.21 clears both: back to Normal.
        let sent = notify.report15(0.21);
        assert_eq!(sent.len(), 1);
        assert_eq!(notify.level15(), PressureLevel15::Normal);
        // Emergency jumps straight from Normal.
        let sent = notify.report15(0.01);
        assert_eq!(sent[0].level, PressureLevel15::Emergency);
    }

    #[test]
    fn cow_fault_copy_and_promote() {
        let mut cow = CowFault15::new();
        cow.create_private15(10, vec![1, 2, 3, 4], true);
        // Singly referenced: promote in place.
        assert_eq!(cow.write_fault15(10), CowOutcome15::Promoted);
        assert!(cow.is_dirty15(10));
        assert_eq!(cow.promotions15(), 1);
        // Fork: share, then a write copies.
        cow.create_private15(11, vec![9; 8], true);
        assert!(cow.share15(11));
        assert!(cow.share15(11));
        assert_eq!(cow.refcount15(11), 3);
        assert_eq!(cow.write_fault15(11), CowOutcome15::Copied);
        assert_eq!(cow.refcount15(11), 2);
        assert_eq!(cow.copies15(), 1);
        // After releasing down to one reference, writes
        // promote again.
        assert!(cow.release15(11));
        assert_eq!(cow.write_fault15(11), CowOutcome15::Promoted);
        // Final release frees the page.
        assert!(cow.release15(11));
        assert_eq!(cow.write_fault15(11), CowOutcome15::Unmapped);
    }

    #[test]
    fn cow_protection_faults_and_accounting() {
        let mut cow = CowFault15::new();
        cow.create_private15(1, vec![0; 100], false);
        assert_eq!(cow.write_fault15(1), CowOutcome15::ProtectionFault);
        assert_eq!(cow.protection_faults15(), 1);
        cow.create_private15(2, vec![0; 50], true);
        cow.share15(2);
        cow.create_private15(3, vec![0; 30], true);
        let (shared, private) = cow.shared_private_bytes15();
        assert_eq!(shared, 50);
        assert_eq!(private, 130);
    }

    #[test]
    fn aslr_slides_are_aligned_and_bounded() {
        let mut aslr = Aslr15::new(0x1234_5678);
        for region in [
            AslrRegion15::Executable,
            AslrRegion15::Library,
            AslrRegion15::Heap,
            AslrRegion15::Stack,
            AslrRegion15::Mmap,
        ] {
            let slide = aslr.slide15(region, 0x1_0000_0000, 0x1_0000);
            assert!(validate_slide15(region, slide), "slide {slide:#x} for {region:?}");
        }
        assert_eq!(aslr.generated_count15(), 5);
        // Deterministic for a fixed seed.
        let mut again = Aslr15::new(0x1234_5678);
        let mut first = Aslr15::new(0x1234_5678);
        assert_eq!(
            again.slide15(AslrRegion15::Heap, 0, 4096),
            first.slide15(AslrRegion15::Heap, 0, 4096)
        );
        assert!(!validate_slide15(AslrRegion15::Stack, 2048));
        assert!(!validate_slide15(AslrRegion15::Stack, 1u64 << (22 + 12)));
    }

    #[test]
    fn aslr_avoids_reserved_ranges() {
        let preferred = 0x1_0000_0000u64;
        // Learn the first slide this seed produces, then
        // reserve exactly that placement: the generator
        // must re-roll and land elsewhere.
        let mut probe = Aslr15::new(42);
        let first_slide = probe.slide15(AslrRegion15::Mmap, preferred, 0x1_0000);
        let mut aslr = Aslr15::new(42);
        aslr.reserve15(preferred + first_slide, preferred + first_slide + 0x1_0000);
        let slide = aslr.slide15(AslrRegion15::Mmap, preferred, 0x1_0000);
        assert_ne!(slide, first_slide);
        assert!(aslr.reroll_count15() >= 1);
        let start = preferred + slide;
        let reserved_start = preferred + first_slide;
        assert!(
            start + 0x1_0000 <= reserved_start || start >= reserved_start + 0x1_0000,
            "placement {start:#x} must clear the reservation"
        );
    }
}
