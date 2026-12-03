//! Guest-memory round 7 (Milestone 92): VM map
//! entry coalescing with Mach inheritance flags,
//! and purgeable volatility transitions with a
//! pressure purge policy and a transition journal.
//! Round 6 resolved addresses through submap trees;
//! this round models the flat `vm_map` entry list
//! a fork inherits from, where adjacent entries
//! merge when nothing distinguishes them, and the
//! purgeable state machine a region walks as
//! pressure comes and goes.

use std::collections::HashMap;

// ---------------------------------------------------------------------
// VM map entries with inheritance
// ---------------------------------------------------------------------

/// Mach VM inheritance: what a fork does with an
/// entry. `Share` keeps the same memory object,
/// `Copy` gives the child a copy (a fresh object
/// here), `None` drops the entry from the child.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Inherit7 {
    Share,
    Copy,
    None,
}

/// One `vm_map_entry`: an address range with a
/// current protection, the maximum it may be
/// raised to, its inheritance, and the memory
/// object backing it at `object_offset`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VmEntry7 {
    pub start: u64,
    pub end: u64,
    pub prot: u32,
    pub max_prot: u32,
    pub inherit: Inherit7,
    pub object: u64,
    pub object_offset: u64,
    pub wired: bool,
}

impl VmEntry7 {
    #[allow(clippy::too_many_arguments)]
    pub fn new7(
        start: u64,
        end: u64,
        prot: u32,
        max_prot: u32,
        inherit: Inherit7,
        object: u64,
        object_offset: u64,
        wired: bool,
    ) -> Self {
        Self {
            start,
            end,
            prot,
            max_prot,
            inherit,
            object,
            object_offset,
            wired,
        }
    }

    pub fn size7(&self) -> u64 {
        self.end.saturating_sub(self.start)
    }

    pub fn contains7(&self, addr: u64) -> bool {
        addr >= self.start && addr < self.end
    }
}

/// Why a VM map operation failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VmError7 {
    Overlap { addr: u64 },
    BadRange { start: u64, end: u64 },
    ProtectionExceedsMax {
        addr: u64,
        requested: u32,
        allowed: u32,
    },
    NotMapped { addr: u64 },
}

/// A flat VM map: entries kept sorted and
/// non-overlapping. Adjacent entries coalesce
/// when they agree on protection, maximum
/// protection, inheritance, and wired state, and
/// are backed by the same object at contiguous
/// offsets.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VmMap7 {
    entries: Vec<VmEntry7>,
}

impl VmMap7 {
    pub fn empty7() -> Self {
        Self::default()
    }

    /// Build a map from entries in any order:
    /// ranges must be non-empty, protections must
    /// fit inside their maxima, and entries must
    /// not overlap. Entries are stored sorted;
    /// coalescing is left to `coalesce7`.
    pub fn new7(mut entries: Vec<VmEntry7>) -> Result<Self, VmError7> {
        for entry in &entries {
            Self::validate_entry(entry)?;
        }
        entries.sort_by_key(|entry| entry.start);
        for pair in entries.windows(2) {
            if pair[1].start < pair[0].end {
                return Err(VmError7::Overlap { addr: pair[1].start });
            }
        }
        Ok(Self { entries })
    }

    fn validate_entry(entry: &VmEntry7) -> Result<(), VmError7> {
        if entry.end <= entry.start {
            return Err(VmError7::BadRange {
                start: entry.start,
                end: entry.end,
            });
        }
        if entry.prot & !entry.max_prot != 0 {
            return Err(VmError7::ProtectionExceedsMax {
                addr: entry.start,
                requested: entry.prot,
                allowed: entry.max_prot,
            });
        }
        Ok(())
    }

    pub fn entries7(&self) -> &[VmEntry7] {
        &self.entries
    }

    pub fn entry_count7(&self) -> usize {
        self.entries.len()
    }

    pub fn total_mapped7(&self) -> u64 {
        self.entries.iter().map(|entry| entry.size7()).sum()
    }

    pub fn lookup7(&self, addr: u64) -> Option<&VmEntry7> {
        let index = self
            .entries
            .partition_point(|entry| entry.start <= addr)
            .checked_sub(1)?;
        let entry = &self.entries[index];
        if entry.contains7(addr) {
            Some(entry)
        } else {
            None
        }
    }

    fn can_merge(low: &VmEntry7, high: &VmEntry7) -> bool {
        low.end == high.start
            && low.prot == high.prot
            && low.max_prot == high.max_prot
            && low.inherit == high.inherit
            && low.wired == high.wired
            && low.object == high.object
            && low.object_offset + low.size7() == high.object_offset
    }

    /// Merge every adjacent pair of entries that
    /// nothing distinguishes. Returns the number
    /// of merges performed (entries eliminated).
    pub fn coalesce7(&mut self) -> usize {
        let mut merges = 0usize;
        let mut index = 0usize;
        while index + 1 < self.entries.len() {
            if Self::can_merge(&self.entries[index], &self.entries[index + 1]) {
                let high_end = self.entries[index + 1].end;
                self.entries[index].end = high_end;
                self.entries.remove(index + 1);
                merges += 1;
            } else {
                index += 1;
            }
        }
        merges
    }

    /// Insert an entry into free space. Overlapping
    /// an existing entry refuses; the map
    /// coalesces after a successful insert.
    pub fn insert7(&mut self, entry: VmEntry7) -> Result<(), VmError7> {
        Self::validate_entry(&entry)?;
        for existing in &self.entries {
            if entry.start < existing.end && existing.start < entry.end {
                return Err(VmError7::Overlap {
                    addr: entry.start.max(existing.start),
                });
            }
        }
        let position = self
            .entries
            .partition_point(|existing| existing.start < entry.start);
        self.entries.insert(position, entry);
        self.coalesce7();
        Ok(())
    }

    /// Split the entry strictly containing `at`
    /// into two entries at `at`, preserving object
    /// offset continuity. A boundary or an address
    /// in a gap splits nothing.
    fn split_at(&mut self, at: u64) {
        let Some(index) = self
            .entries
            .iter()
            .position(|entry| entry.start < at && at < entry.end)
        else {
            return;
        };
        let original = self.entries[index];
        self.entries[index].end = at;
        self.entries.insert(
            index + 1,
            VmEntry7 {
                start: at,
                object_offset: original.object_offset + (at - original.start),
                ..original
            },
        );
    }

    /// Check that `[start, end)` is fully mapped,
    /// reporting the first unmapped address.
    fn check_coverage(&self, start: u64, end: u64) -> Result<(), VmError7> {
        let mut cursor = start;
        for entry in &self.entries {
            if entry.end <= cursor {
                continue;
            }
            if entry.start >= end {
                break;
            }
            if entry.start > cursor {
                return Err(VmError7::NotMapped { addr: cursor });
            }
            cursor = entry.end.min(end);
            if cursor >= end {
                return Ok(());
            }
        }
        if cursor < end {
            return Err(VmError7::NotMapped { addr: cursor });
        }
        Ok(())
    }

    /// Change protections over `[start, end)`. The
    /// range must be fully mapped and the new
    /// protection must fit inside every overlapped
    /// entry's maximum; a refusal changes nothing.
    /// Entries split at the range boundaries and
    /// the map coalesces afterward.
    pub fn protect7(&mut self, start: u64, end: u64, prot: u32) -> Result<(), VmError7> {
        if end <= start {
            return Err(VmError7::BadRange { start, end });
        }
        self.check_coverage(start, end)?;
        for entry in &self.entries {
            if entry.start < end && start < entry.end && prot & !entry.max_prot != 0 {
                return Err(VmError7::ProtectionExceedsMax {
                    addr: entry.start.max(start),
                    requested: prot,
                    allowed: entry.max_prot,
                });
            }
        }
        self.split_at(start);
        self.split_at(end);
        for entry in &mut self.entries {
            if entry.start >= start && entry.end <= end {
                entry.prot = prot;
            }
        }
        self.coalesce7();
        Ok(())
    }

    /// Change inheritance over `[start, end)`.
    /// The range must be fully mapped; entries
    /// split at the boundaries and the map
    /// coalesces afterward.
    pub fn set_inherit7(
        &mut self,
        start: u64,
        end: u64,
        inherit: Inherit7,
    ) -> Result<(), VmError7> {
        if end <= start {
            return Err(VmError7::BadRange { start, end });
        }
        self.check_coverage(start, end)?;
        self.split_at(start);
        self.split_at(end);
        for entry in &mut self.entries {
            if entry.start >= start && entry.end <= end {
                entry.inherit = inherit;
            }
        }
        self.coalesce7();
        Ok(())
    }

    /// Fork the map. `Share` entries keep their
    /// object, `Copy` entries move to fresh object
    /// ids allocated above the largest existing
    /// object id (entries sharing one object share
    /// its copy, so aliasing survives the fork),
    /// and `None` entries are dropped. Inheritance
    /// flags carry into the child unchanged.
    pub fn fork7(&self) -> VmMap7 {
        let mut next_object = self
            .entries
            .iter()
            .map(|entry| entry.object)
            .max()
            .map(|max| max.saturating_add(1))
            .unwrap_or(1);
        let mut copies: HashMap<u64, u64> = HashMap::new();
        let mut child = Vec::new();
        for entry in &self.entries {
            match entry.inherit {
                Inherit7::Share => child.push(*entry),
                Inherit7::Copy => {
                    let fresh = *copies.entry(entry.object).or_insert_with(|| {
                        let id = next_object;
                        next_object = next_object.saturating_add(1);
                        id
                    });
                    child.push(VmEntry7 {
                        object: fresh,
                        ..*entry
                    });
                }
                Inherit7::None => {}
            }
        }
        VmMap7 { entries: child }
    }
}

// ---------------------------------------------------------------------
// Purgeable volatility transitions
// ---------------------------------------------------------------------

/// A purgeable region's volatility state. A
/// `Purged` region's content is lost; an
/// `Obsolete` region is discarded entirely and
/// refuses further use until re-added.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Volatility7 {
    Nonvolatile,
    Volatile,
    Purged,
    Obsolete,
}

/// Memory pressure levels for purge decisions.
/// `Normal` purges nothing; `Warning` and
/// `Critical` purge volatile regions (nonvolatile
/// regions never purge in this manager, so the
/// two levels differ only in the report).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pressure7 {
    Normal,
    Warning,
    Critical,
}

/// Why a journal transition happened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JournalReason7 {
    SetVolatile,
    PressurePurge,
    AccessFault,
    Write,
    Obsolete,
}

/// What an access to a region found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access7 {
    /// Content was valid.
    Hit,
    /// Content had been purged; the access faults
    /// and the region now reads as zeros.
    PurgedFault,
}

/// Why a purgeable operation failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PurgeError7 {
    NotFound(String),
    Obsolete(String),
    AlreadyExists(String),
    BadSize { size: u64 },
    WriteTooLarge { size: u64, bytes: u64 },
}

/// What one pressure purge did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PurgeReport7 {
    pub level: Pressure7,
    pub target_bytes: u64,
    pub bytes_freed: u64,
    /// Region ids in the order they purged.
    pub purged: Vec<String>,
    pub target_met: bool,
}

/// Aggregate purgeable accounting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stats7 {
    pub volatile_bytes: u64,
    pub nonvolatile_bytes: u64,
    pub purged_bytes_total: u64,
    pub faults: u64,
    pub purges: u64,
    pub regions: usize,
    pub obsolete_regions: usize,
}

/// A snapshot of one region.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegionInfo7 {
    pub id: String,
    pub size: u64,
    pub priority: i32,
    pub state: Volatility7,
    pub content_valid: bool,
    pub dirty_bytes: u64,
}

#[derive(Debug, Clone)]
struct RegionState7 {
    size: u64,
    priority: i32,
    state: Volatility7,
    content_valid: bool,
    dirty_bytes: u64,
}

/// Purgeable regions by name, with honest content
/// validity: a purge loses content, a write makes
/// it valid and dirty again, and an access after
/// a purge faults the zeroed content back in.
/// Every state or validity transition is journaled
/// in order. Lower priority values purge first;
/// ties go to the larger region, then by name.
#[derive(Debug, Default)]
pub struct PurgeableManager7 {
    regions: HashMap<String, RegionState7>,
    journal: Vec<(String, Volatility7, Volatility7, JournalReason7)>,
    faults: u64,
    purges: u64,
    purged_bytes_total: u64,
}

impl PurgeableManager7 {
    pub fn new7() -> Self {
        Self::default()
    }

    fn journal(
        &mut self,
        id: &str,
        from: Volatility7,
        to: Volatility7,
        reason: JournalReason7,
    ) {
        self.journal.push((id.to_string(), from, to, reason));
    }

    /// Add a region: nonvolatile, zeroed, valid.
    /// Re-adding an obsolete region revives it as
    /// a fresh region; adding over a live region
    /// refuses.
    pub fn add_region7(
        &mut self,
        id: &str,
        size: u64,
        priority: i32,
    ) -> Result<(), PurgeError7> {
        if size == 0 {
            return Err(PurgeError7::BadSize { size });
        }
        if let Some(existing) = self.regions.get(id) {
            if existing.state != Volatility7::Obsolete {
                return Err(PurgeError7::AlreadyExists(id.to_string()));
            }
        }
        self.regions.insert(
            id.to_string(),
            RegionState7 {
                size,
                priority,
                state: Volatility7::Nonvolatile,
                content_valid: true,
                dirty_bytes: 0,
            },
        );
        Ok(())
    }

    fn region_mut(&mut self, id: &str) -> Result<&mut RegionState7, PurgeError7> {
        let region = self
            .regions
            .get_mut(id)
            .ok_or_else(|| PurgeError7::NotFound(id.to_string()))?;
        if region.state == Volatility7::Obsolete {
            return Err(PurgeError7::Obsolete(id.to_string()));
        }
        Ok(region)
    }

    pub fn region7(&self, id: &str) -> Option<RegionInfo7> {
        self.regions.get(id).map(|region| RegionInfo7 {
            id: id.to_string(),
            size: region.size,
            priority: region.priority,
            state: region.state,
            content_valid: region.content_valid,
            dirty_bytes: region.dirty_bytes,
        })
    }

    pub fn state7(&self, id: &str) -> Option<Volatility7> {
        self.regions.get(id).map(|region| region.state)
    }

    /// Write `bytes` bytes into a region: content
    /// becomes valid and the written bytes count
    /// as dirty (capped at the region size). A
    /// write to a purged region resurrects it as
    /// volatile with valid dirty content. A
    /// zero-byte write changes nothing.
    pub fn write7(&mut self, id: &str, bytes: u64) -> Result<(), PurgeError7> {
        let region = self.region_mut(id)?;
        if bytes > region.size {
            return Err(PurgeError7::WriteTooLarge {
                size: region.size,
                bytes,
            });
        }
        if bytes == 0 {
            return Ok(());
        }
        let before_state = region.state;
        let before_valid = region.content_valid;
        if region.state == Volatility7::Purged {
            region.state = Volatility7::Volatile;
            region.dirty_bytes = bytes;
        } else {
            region.dirty_bytes = region.dirty_bytes.saturating_add(bytes).min(region.size);
        }
        region.content_valid = true;
        let after_state = region.state;
        if before_state != after_state || before_valid != region.content_valid {
            self.journal(id, before_state, after_state, JournalReason7::Write);
        }
        Ok(())
    }

    /// Set volatility, returning the previous
    /// state. Setting a purged region nonvolatile
    /// keeps its content lost (`content_valid`
    /// stays false) until a write or access faults
    /// zeros in; setting a content-lost nonvolatile
    /// region volatile reports it as purged again.
    pub fn set_volatile7(
        &mut self,
        id: &str,
        volatile: bool,
    ) -> Result<Volatility7, PurgeError7> {
        let region = self.region_mut(id)?;
        let previous = region.state;
        if volatile {
            if region.state == Volatility7::Nonvolatile {
                region.state = if region.content_valid {
                    Volatility7::Volatile
                } else {
                    Volatility7::Purged
                };
            }
        } else if matches!(region.state, Volatility7::Volatile | Volatility7::Purged) {
            region.state = Volatility7::Nonvolatile;
        }
        let after = region.state;
        if after != previous {
            self.journal(id, previous, after, JournalReason7::SetVolatile);
        }
        Ok(previous)
    }

    /// Access a region. Valid content hits. A
    /// purged region faults: it becomes volatile
    /// with zeroed valid content. A nonvolatile
    /// region whose content was lost before it was
    /// claimed also faults, zeroing in place.
    pub fn access7(&mut self, id: &str) -> Result<Access7, PurgeError7> {
        let region = self.region_mut(id)?;
        if region.content_valid {
            return Ok(Access7::Hit);
        }
        let before = region.state;
        region.content_valid = true;
        region.dirty_bytes = 0;
        if region.state == Volatility7::Purged {
            region.state = Volatility7::Volatile;
        }
        let after = region.state;
        self.faults += 1;
        self.journal(id, before, after, JournalReason7::AccessFault);
        Ok(Access7::PurgedFault)
    }

    /// Purge volatile regions under pressure,
    /// lowest priority first (ties: larger first,
    /// then by name), until `target_bytes` are
    /// freed or no volatile region remains.
    /// Nonvolatile, purged, and obsolete regions
    /// never purge; `Normal` pressure purges
    /// nothing.
    pub fn purge_under_pressure7(
        &mut self,
        level: Pressure7,
        target_bytes: u64,
    ) -> PurgeReport7 {
        let mut report = PurgeReport7 {
            level,
            target_bytes,
            bytes_freed: 0,
            purged: Vec::new(),
            target_met: target_bytes == 0,
        };
        if level == Pressure7::Normal || target_bytes == 0 {
            return report;
        }
        let mut candidates: Vec<(i32, u64, String)> = self
            .regions
            .iter()
            .filter(|(_, region)| region.state == Volatility7::Volatile)
            .map(|(id, region)| (region.priority, region.size, id.clone()))
            .collect();
        candidates.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| b.1.cmp(&a.1))
                .then_with(|| a.2.cmp(&b.2))
        });
        for (_, size, id) in candidates {
            if report.bytes_freed >= target_bytes {
                break;
            }
            let region = self.regions.get_mut(&id).expect("candidate exists");
            region.state = Volatility7::Purged;
            region.content_valid = false;
            region.dirty_bytes = 0;
            self.purges += 1;
            self.purged_bytes_total = self.purged_bytes_total.saturating_add(size);
            report.bytes_freed = report.bytes_freed.saturating_add(size);
            report.purged.push(id.clone());
            self.journal(
                &id,
                Volatility7::Volatile,
                Volatility7::Purged,
                JournalReason7::PressurePurge,
            );
        }
        report.target_met = report.bytes_freed >= target_bytes;
        report
    }

    /// Discard a region: content is dropped and
    /// writes, accesses, and volatility changes
    /// refuse until the region is re-added.
    /// Obsoleting an obsolete region is a no-op.
    /// Returns the state before the call.
    pub fn obsolete7(&mut self, id: &str) -> Result<Volatility7, PurgeError7> {
        let region = self
            .regions
            .get_mut(id)
            .ok_or_else(|| PurgeError7::NotFound(id.to_string()))?;
        let previous = region.state;
        if previous == Volatility7::Obsolete {
            return Ok(previous);
        }
        region.state = Volatility7::Obsolete;
        region.content_valid = false;
        region.dirty_bytes = 0;
        self.journal(id, previous, Volatility7::Obsolete, JournalReason7::Obsolete);
        Ok(previous)
    }

    pub fn stats7(&self) -> Stats7 {
        let mut volatile_bytes = 0u64;
        let mut nonvolatile_bytes = 0u64;
        let mut obsolete_regions = 0usize;
        for region in self.regions.values() {
            match region.state {
                Volatility7::Volatile => volatile_bytes += region.size,
                Volatility7::Nonvolatile => nonvolatile_bytes += region.size,
                Volatility7::Obsolete => obsolete_regions += 1,
                Volatility7::Purged => {}
            }
        }
        Stats7 {
            volatile_bytes,
            nonvolatile_bytes,
            purged_bytes_total: self.purged_bytes_total,
            faults: self.faults,
            purges: self.purges,
            regions: self.regions.len(),
            obsolete_regions,
        }
    }

    /// Every transition in order: (region id,
    /// from, to, reason). A write or access that
    /// only restores content validity journals
    /// with equal from/to states.
    pub fn journal7(&self) -> &[(String, Volatility7, Volatility7, JournalReason7)] {
        &self.journal
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PROT_EXEC, PROT_READ, PROT_WRITE};

    const R: u32 = PROT_READ;
    const W: u32 = PROT_WRITE;
    const X: u32 = PROT_EXEC;

    fn entry7(
        start: u64,
        end: u64,
        prot: u32,
        max_prot: u32,
        inherit: Inherit7,
        object: u64,
        object_offset: u64,
    ) -> VmEntry7 {
        VmEntry7::new7(start, end, prot, max_prot, inherit, object, object_offset, false)
    }

    #[test]
    fn new7_validates_ranges_protection_and_overlap() {
        // Unsorted input is stored sorted.
        let map = VmMap7::new7(vec![
            entry7(0x3000, 0x4000, R, R | W, Inherit7::Copy, 2, 0),
            entry7(0x1000, 0x2000, R, R | W, Inherit7::Copy, 1, 0),
        ])
        .unwrap();
        assert_eq!(map.entries7()[0].start, 0x1000);
        assert_eq!(map.entry_count7(), 2);
        assert_eq!(map.total_mapped7(), 0x2000);
        // Empty range.
        assert_eq!(
            VmMap7::new7(vec![entry7(0x1000, 0x1000, R, R, Inherit7::Copy, 1, 0)]),
            Err(VmError7::BadRange {
                start: 0x1000,
                end: 0x1000
            })
        );
        // Protection above its maximum.
        assert_eq!(
            VmMap7::new7(vec![entry7(0x1000, 0x2000, R | W, R, Inherit7::Copy, 1, 0)]),
            Err(VmError7::ProtectionExceedsMax {
                addr: 0x1000,
                requested: R | W,
                allowed: R
            })
        );
        // Overlap.
        assert_eq!(
            VmMap7::new7(vec![
                entry7(0x1000, 0x3000, R, R, Inherit7::Copy, 1, 0),
                entry7(0x2000, 0x4000, R, R, Inherit7::Copy, 1, 0x1000),
            ]),
            Err(VmError7::Overlap { addr: 0x2000 })
        );
    }

    #[test]
    fn coalesce_merges_only_indistinguishable_neighbours() {
        let mut map = VmMap7::new7(vec![
            entry7(0x1000, 0x2000, R, R | W, Inherit7::Copy, 7, 0),
            entry7(0x2000, 0x3000, R, R | W, Inherit7::Copy, 7, 0x1000),
            // Different object: cannot merge with the
            // merged entry above.
            entry7(0x3000, 0x4000, R, R | W, Inherit7::Copy, 8, 0),
            // Same object as previous but offset is
            // not contiguous (skips 0x1000).
            entry7(0x4000, 0x5000, R, R | W, Inherit7::Copy, 8, 0x2000),
            // Contiguous with previous, but a
            // different protection.
            entry7(0x5000, 0x6000, R | W, R | W, Inherit7::Copy, 8, 0x3000),
            // Contiguous, same protection, but a
            // different inheritance.
            entry7(0x6000, 0x7000, R | W, R | W, Inherit7::Share, 8, 0x4000),
            // A gap before this one: never merges.
            entry7(0x8000, 0x9000, R | W, R | W, Inherit7::Share, 8, 0x5000),
        ])
        .unwrap();
        assert_eq!(map.coalesce7(), 1);
        assert_eq!(map.entry_count7(), 6);
        assert_eq!(map.entries7()[0].end, 0x3000);
        assert_eq!(map.entries7()[0].object_offset, 0);
        // Coalescing again merges nothing.
        assert_eq!(map.coalesce7(), 0);
        // Wired state also blocks a merge.
        let mut wired = VmMap7::new7(vec![
            VmEntry7::new7(0x1000, 0x2000, R, R, Inherit7::Copy, 1, 0, true),
            entry7(0x2000, 0x3000, R, R, Inherit7::Copy, 1, 0x1000),
        ])
        .unwrap();
        assert_eq!(wired.coalesce7(), 0);
    }

    #[test]
    fn insert_refuses_overlap_and_coalesces() {
        let mut map = VmMap7::new7(vec![entry7(
            0x1000, 0x2000, R, R | W, Inherit7::Copy, 7, 0,
        )])
        .unwrap();
        // Overlap refuses and changes nothing.
        assert_eq!(
            map.insert7(entry7(0x1800, 0x2800, R, R | W, Inherit7::Copy, 9, 0)),
            Err(VmError7::Overlap { addr: 0x1800 })
        );
        assert_eq!(map.entry_count7(), 1);
        // An adjacent contiguous entry merges on
        // insert.
        map.insert7(entry7(0x2000, 0x3000, R, R | W, Inherit7::Copy, 7, 0x1000))
            .unwrap();
        assert_eq!(map.entry_count7(), 1);
        assert_eq!(map.entries7()[0].end, 0x3000);
        // An entry below with a different object
        // stays separate.
        map.insert7(entry7(0x0, 0x1000, R | X, R | X, Inherit7::Share, 3, 0))
            .unwrap();
        assert_eq!(map.entry_count7(), 2);
        assert_eq!(map.lookup7(0x800).unwrap().object, 3);
        assert_eq!(map.lookup7(0x2800).unwrap().object, 7);
        assert!(map.lookup7(0x3000).is_none());
    }

    #[test]
    fn protect_splits_respects_max_and_coalesces() {
        let mut map = VmMap7::new7(vec![entry7(
            0x1000, 0x4000, R, R | W, Inherit7::Copy, 7, 0,
        )])
        .unwrap();
        // Raising the middle page splits the entry
        // three ways; object offsets stay
        // continuous.
        map.protect7(0x2000, 0x3000, R | W).unwrap();
        assert_eq!(map.entry_count7(), 3);
        assert_eq!(map.entries7()[1].prot, R | W);
        assert_eq!(map.entries7()[1].object_offset, 0x1000);
        assert_eq!(map.entries7()[2].object_offset, 0x2000);
        // Lowering it back coalesces to one entry.
        map.protect7(0x2000, 0x3000, R).unwrap();
        assert_eq!(map.entry_count7(), 1);
        // Beyond the maximum refuses atomically.
        assert_eq!(
            map.protect7(0x1000, 0x4000, R | X),
            Err(VmError7::ProtectionExceedsMax {
                addr: 0x1000,
                requested: R | X,
                allowed: R | W
            })
        );
        assert_eq!(map.entry_count7(), 1);
        assert_eq!(map.entries7()[0].prot, R);
        // Unmapped and gapped ranges refuse.
        assert_eq!(
            map.protect7(0x4000, 0x5000, R),
            Err(VmError7::NotMapped { addr: 0x4000 })
        );
        assert_eq!(
            map.protect7(0x3000, 0x5000, R),
            Err(VmError7::NotMapped { addr: 0x4000 })
        );
        assert_eq!(
            map.protect7(0x3000, 0x3000, R),
            Err(VmError7::BadRange {
                start: 0x3000,
                end: 0x3000
            })
        );
    }

    #[test]
    fn set_inherit_splits_and_coalesces() {
        let mut map = VmMap7::new7(vec![entry7(
            0x1000, 0x4000, R | W, R | W, Inherit7::Copy, 7, 0,
        )])
        .unwrap();
        map.set_inherit7(0x2000, 0x3000, Inherit7::None).unwrap();
        assert_eq!(map.entry_count7(), 3);
        assert_eq!(map.lookup7(0x2500).unwrap().inherit, Inherit7::None);
        assert_eq!(map.lookup7(0x1500).unwrap().inherit, Inherit7::Copy);
        // Restoring the inheritance coalesces.
        map.set_inherit7(0x2000, 0x3000, Inherit7::Copy).unwrap();
        assert_eq!(map.entry_count7(), 1);
        assert_eq!(
            map.set_inherit7(0x0, 0x1000, Inherit7::Share),
            Err(VmError7::NotMapped { addr: 0 })
        );
    }

    #[test]
    fn fork_applies_inheritance() {
        let map = VmMap7::new7(vec![
            entry7(0x1000, 0x2000, R, R, Inherit7::Share, 10, 0),
            entry7(0x2000, 0x3000, R | W, R | W, Inherit7::Copy, 20, 0),
            // A second, non-contiguous entry of the
            // same copy object: shares the copy.
            entry7(0x4000, 0x5000, R | W, R | W, Inherit7::Copy, 20, 0x5000),
            entry7(0x5000, 0x6000, R | W, R | W, Inherit7::Copy, 30, 0),
            entry7(0x6000, 0x7000, R | W, R | W, Inherit7::None, 40, 0),
        ])
        .unwrap();
        let child = map.fork7();
        assert_eq!(child.entry_count7(), 4, "None entry dropped");
        assert_eq!(child.total_mapped7(), 0x4000);
        // Share keeps its object.
        assert_eq!(child.lookup7(0x1500).unwrap().object, 10);
        // Copy objects are fresh, above the largest
        // existing id (40), allocated per object.
        let copy_a = child.lookup7(0x2500).unwrap().object;
        let copy_b = child.lookup7(0x4500).unwrap().object;
        let copy_c = child.lookup7(0x5500).unwrap().object;
        assert_eq!(copy_a, 41);
        assert_eq!(copy_b, 41, "same object shares its copy");
        assert_eq!(copy_c, 42);
        // Offsets and inheritance survive.
        assert_eq!(child.lookup7(0x4500).unwrap().object_offset, 0x5000);
        assert_eq!(child.lookup7(0x2500).unwrap().inherit, Inherit7::Copy);
        assert!(child.lookup7(0x6500).is_none());
        // The parent is unchanged.
        assert_eq!(map.lookup7(0x2500).unwrap().object, 20);
        // Forking an empty map stays empty.
        assert_eq!(VmMap7::empty7().fork7().entry_count7(), 0);
    }

    fn manager7() -> PurgeableManager7 {
        let mut manager = PurgeableManager7::new7();
        manager.add_region7("cache", 4096, 1).unwrap();
        manager.add_region7("images", 8192, 5).unwrap();
        manager.add_region7("db", 2048, 9).unwrap();
        manager
    }

    #[test]
    fn volatility_transition_table() {
        let mut manager = manager7();
        assert_eq!(manager.state7("cache"), Some(Volatility7::Nonvolatile));
        // Nonvolatile -> Volatile -> Nonvolatile,
        // previous state reported each time.
        assert_eq!(
            manager.set_volatile7("cache", true).unwrap(),
            Volatility7::Nonvolatile
        );
        assert_eq!(manager.state7("cache"), Some(Volatility7::Volatile));
        assert_eq!(
            manager.set_volatile7("cache", true).unwrap(),
            Volatility7::Volatile,
            "setting volatile twice is a no-op"
        );
        assert_eq!(
            manager.set_volatile7("cache", false).unwrap(),
            Volatility7::Volatile
        );
        assert_eq!(manager.state7("cache"), Some(Volatility7::Nonvolatile));
        // Volatile -> Purged under pressure.
        manager.set_volatile7("cache", true).unwrap();
        manager.purge_under_pressure7(Pressure7::Warning, 4096);
        assert_eq!(manager.state7("cache"), Some(Volatility7::Purged));
        // Purged -> Nonvolatile: content stays lost.
        assert_eq!(
            manager.set_volatile7("cache", false).unwrap(),
            Volatility7::Purged
        );
        let info = manager.region7("cache").unwrap();
        assert_eq!(info.state, Volatility7::Nonvolatile);
        assert!(!info.content_valid);
        // Nonvolatile with lost content -> volatile
        // reports purged again.
        manager.set_volatile7("cache", true).unwrap();
        assert_eq!(manager.state7("cache"), Some(Volatility7::Purged));
        // Purged -> write -> Volatile, valid, dirty.
        manager.write7("cache", 100).unwrap();
        let info = manager.region7("cache").unwrap();
        assert_eq!(info.state, Volatility7::Volatile);
        assert!(info.content_valid);
        assert_eq!(info.dirty_bytes, 100);
        // Unknown regions refuse.
        assert!(matches!(
            manager.set_volatile7("missing", true),
            Err(PurgeError7::NotFound(_))
        ));
    }

    #[test]
    fn pressure_purge_ordering_and_nonvolatile_immunity() {
        let mut manager = manager7();
        manager.add_region7("thumbs", 8192, 1).unwrap();
        // cache (prio 1, 4096) and thumbs (prio 1,
        // 8192) are volatile; images (prio 5) is
        // volatile; db (prio 9) stays nonvolatile.
        manager.set_volatile7("cache", true).unwrap();
        manager.set_volatile7("thumbs", true).unwrap();
        manager.set_volatile7("images", true).unwrap();
        manager.write7("db", 2048).unwrap();
        // Normal pressure purges nothing.
        let report = manager.purge_under_pressure7(Pressure7::Normal, 100_000);
        assert_eq!(report.bytes_freed, 0);
        assert!(!report.target_met);
        // Lowest priority first; within a priority,
        // largest first: thumbs, then cache, then
        // images. Target 9000 stops after cache.
        let report = manager.purge_under_pressure7(Pressure7::Warning, 9_000);
        assert_eq!(report.purged, vec!["thumbs", "cache"]);
        assert_eq!(report.bytes_freed, 12_288);
        assert!(report.target_met);
        assert_eq!(manager.state7("images"), Some(Volatility7::Volatile));
        // Critical purges the remaining volatile
        // region but never the nonvolatile one, and
        // reports the shortfall.
        let report = manager.purge_under_pressure7(Pressure7::Critical, 100_000);
        assert_eq!(report.purged, vec!["images"]);
        assert!(!report.target_met);
        assert_eq!(manager.state7("db"), Some(Volatility7::Nonvolatile));
        assert_eq!(manager.access7("db").unwrap(), Access7::Hit);
        let stats = manager.stats7();
        assert_eq!(stats.purges, 3);
        assert_eq!(stats.purged_bytes_total, 20_480);
        assert_eq!(stats.volatile_bytes, 0);
        assert_eq!(stats.nonvolatile_bytes, 2048);
    }

    #[test]
    fn access_after_purge_faults_and_zeroes() {
        let mut manager = manager7();
        manager.write7("cache", 500).unwrap();
        assert_eq!(manager.access7("cache").unwrap(), Access7::Hit);
        manager.set_volatile7("cache", true).unwrap();
        manager.purge_under_pressure7(Pressure7::Warning, 4096);
        let info = manager.region7("cache").unwrap();
        assert_eq!(info.state, Volatility7::Purged);
        assert!(!info.content_valid);
        assert_eq!(info.dirty_bytes, 0);
        // The first access faults and leaves the
        // region volatile with zeroed valid content;
        // the next access hits.
        assert_eq!(manager.access7("cache").unwrap(), Access7::PurgedFault);
        let info = manager.region7("cache").unwrap();
        assert_eq!(info.state, Volatility7::Volatile);
        assert!(info.content_valid);
        assert_eq!(info.dirty_bytes, 0);
        assert_eq!(manager.access7("cache").unwrap(), Access7::Hit);
        assert_eq!(manager.stats7().faults, 1);
        // A nonvolatile region whose content was
        // lost before claiming faults in place.
        manager.purge_under_pressure7(Pressure7::Warning, 4096);
        manager.set_volatile7("cache", false).unwrap();
        assert_eq!(manager.access7("cache").unwrap(), Access7::PurgedFault);
        let info = manager.region7("cache").unwrap();
        assert_eq!(info.state, Volatility7::Nonvolatile);
        assert!(info.content_valid);
        assert_eq!(manager.stats7().faults, 2);
        // Dirty accounting caps at the region size
        // and oversized writes refuse.
        manager.write7("cache", 4000).unwrap();
        manager.write7("cache", 4000).unwrap();
        assert_eq!(manager.region7("cache").unwrap().dirty_bytes, 4096);
        assert!(matches!(
            manager.write7("cache", 4097),
            Err(PurgeError7::WriteTooLarge { .. })
        ));
    }

    #[test]
    fn obsolete_refuses_and_readd_revives() {
        let mut manager = manager7();
        manager.write7("cache", 10).unwrap();
        assert_eq!(manager.obsolete7("cache").unwrap(), Volatility7::Nonvolatile);
        assert_eq!(manager.state7("cache"), Some(Volatility7::Obsolete));
        assert!(matches!(
            manager.write7("cache", 1),
            Err(PurgeError7::Obsolete(_))
        ));
        assert!(matches!(
            manager.access7("cache"),
            Err(PurgeError7::Obsolete(_))
        ));
        assert!(matches!(
            manager.set_volatile7("cache", true),
            Err(PurgeError7::Obsolete(_))
        ));
        // Obsoleting again is a no-op.
        assert_eq!(manager.obsolete7("cache").unwrap(), Volatility7::Obsolete);
        // Re-adding revives it fresh; adding over a
        // live region refuses.
        manager.add_region7("cache", 1024, 3).unwrap();
        let info = manager.region7("cache").unwrap();
        assert_eq!(info.state, Volatility7::Nonvolatile);
        assert_eq!(info.size, 1024);
        assert!(info.content_valid);
        assert!(matches!(
            manager.add_region7("cache", 1024, 3),
            Err(PurgeError7::AlreadyExists(_))
        ));
        assert!(matches!(
            manager.add_region7("zero", 0, 0),
            Err(PurgeError7::BadSize { .. })
        ));
        assert_eq!(manager.stats7().obsolete_regions, 0);
    }

    #[test]
    fn journal_records_transitions_in_order() {
        let mut manager = manager7();
        manager.set_volatile7("cache", true).unwrap();
        manager.purge_under_pressure7(Pressure7::Warning, 4096);
        manager.access7("cache").unwrap();
        manager.write7("cache", 10).unwrap();
        manager.purge_under_pressure7(Pressure7::Warning, 4096);
        manager.write7("cache", 20).unwrap();
        manager.obsolete7("cache").unwrap();
        let journal: Vec<(&str, Volatility7, Volatility7, JournalReason7)> = manager
            .journal7()
            .iter()
            .map(|(id, from, to, reason)| (id.as_str(), *from, *to, *reason))
            .collect();
        assert_eq!(
            journal,
            vec![
                (
                    "cache",
                    Volatility7::Nonvolatile,
                    Volatility7::Volatile,
                    JournalReason7::SetVolatile
                ),
                (
                    "cache",
                    Volatility7::Volatile,
                    Volatility7::Purged,
                    JournalReason7::PressurePurge
                ),
                (
                    "cache",
                    Volatility7::Purged,
                    Volatility7::Volatile,
                    JournalReason7::AccessFault
                ),
                // The write at valid volatile content
                // changes no state: no journal entry.
                (
                    "cache",
                    Volatility7::Volatile,
                    Volatility7::Purged,
                    JournalReason7::PressurePurge
                ),
                (
                    "cache",
                    Volatility7::Purged,
                    Volatility7::Volatile,
                    JournalReason7::Write
                ),
                (
                    "cache",
                    Volatility7::Volatile,
                    Volatility7::Obsolete,
                    JournalReason7::Obsolete
                ),
            ]
        );
    }
}
