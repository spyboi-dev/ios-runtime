//! Per-copy used-range sync tracking and texture-over-Shared
//! copy-in decisions.
//!
//! Oracle: `docs/reference/idroid.md` round 45 (semantics
//! only, GPL-3.0 upstream; no code copied).
//!
//! A copy of guest memory syncs only the bytes its uses
//! reach. A buffer bound to a shader slot, an index,
//! indirect or tessellation-factor buffer, a visibility
//! result buffer, a synchronize, and a texture over a buffer
//! each reach the buffer's own bytes within the copy, not
//! every byte of the copy. Up to [`MAX_SYNC_RANGES`] ranges
//! per copy stay apart. A two-plane texture (YCbCr,
//! RGB10A8_2P_XR10) syncs the whole copy: its image reads a
//! plane its own byte range does not name.
//!
//! Cap behavior, chosen here: ranges that overlap or touch
//! merge exactly (no added bytes). When a new disjoint range
//! would exceed the cap, the adjacent pair whose merge adds
//! the fewest bytes merges first, repeated until the set is
//! back at the cap. The cap never widens the plan to the
//! whole copy by itself; added bytes are bounded by the
//! smallest gaps between neighbouring ranges.
//!
//! A texture over a Shared block copies in once after an
//! announced host write changed its bytes, not at every
//! submission that reads it. Unannounced writes keep
//! copy-in per read. A GPU fill does not mark the block
//! host-dirty; it marks the contents changed on the GPU
//! side, which the texture has not seen, so the next read
//! copies in once and later reads copy nothing until the
//! next write or fill (the oracle's 1/1/1/0 count over
//! write, write, GPU fill, no write).
//!
//! Honest scope: this crate has no guest submission path
//! that owns copies of guest memory yet, so this module is
//! the tracker and decision API plus host-model wiring on
//! `MTLBuffer` / `MTLTexture`. It does not claim GPU
//! submission wiring.

use crate::textures::MTLBiplanarSurface;
use crate::MTLBuffer;
use std::fmt;

/// Ranges kept apart per copy before least-inflating merges.
pub const MAX_SYNC_RANGES: usize = 64;

/// A byte range within a copy: `[offset, offset + length)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct ByteRange {
    pub offset: usize,
    pub length: usize,
}

impl ByteRange {
    pub fn new(offset: usize, length: usize) -> Self {
        Self { offset, length }
    }

    pub fn end(&self) -> usize {
        self.offset + self.length
    }

    pub fn is_empty(&self) -> bool {
        self.length == 0
    }
}

/// What kind of use reaches bytes in a copy. Every variant
/// except `TwoPlaneTexture` reaches exactly the named
/// buffer's own bytes; a two-plane texture reaches the
/// whole copy regardless of the range named.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyUseKind {
    ShaderSlot,
    IndexBuffer,
    IndirectBuffer,
    TessellationFactorBuffer,
    VisibilityResultBuffer,
    Synchronize,
    TextureOverBuffer,
    TwoPlaneTexture,
}

impl CopyUseKind {
    pub fn reaches_whole_copy(self) -> bool {
        matches!(self, Self::TwoPlaneTexture)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BufferSyncError {
    /// A use named bytes outside the copy.
    OutOfBounds {
        offset: usize,
        length: usize,
        copy_length: usize,
    },
    /// A copy with no bytes cannot be tracked.
    EmptyCopy,
    /// A compare-copy slice shorter than the copy it stands for.
    ShortSlice {
        slice_length: usize,
        copy_length: usize,
    },
}

impl fmt::Display for BufferSyncError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OutOfBounds {
                offset,
                length,
                copy_length,
            } => write!(
                f,
                "use at {offset}+{length} is outside the {copy_length}-byte copy"
            ),
            Self::EmptyCopy => write!(f, "copy length is zero"),
            Self::ShortSlice {
                slice_length,
                copy_length,
            } => write!(
                f,
                "slice of {slice_length} bytes is shorter than the {copy_length}-byte copy"
            ),
        }
    }
}

impl std::error::Error for BufferSyncError {}

/// The bytes one sync of a copy must compare/copy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncPlan {
    pub ranges: Vec<ByteRange>,
    pub total_bytes: usize,
    pub whole_copy: bool,
    pub copy_length: usize,
}

/// Outcome of running a plan as a compare-copy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompareCopyOutcome {
    /// Bytes compared: exactly the plan's total.
    pub bytes_compared: usize,
    /// Bytes actually written to the destination (differing
    /// bytes inside the plan's ranges).
    pub bytes_copied: usize,
    pub range_count: usize,
    pub whole_copy: bool,
}

/// Used-range set for one copy of guest memory.
///
/// Invariant: `ranges` is sorted, disjoint, and
/// non-touching, with at most [`MAX_SYNC_RANGES`] entries,
/// unless `whole_copy` is set (ranges are then retained for
/// inspection but the plan is the whole copy).
#[derive(Debug, Clone)]
pub struct CopySyncTracker {
    copy_length: usize,
    ranges: Vec<ByteRange>,
    whole_copy: bool,
}

impl CopySyncTracker {
    pub fn new(copy_length: usize) -> Result<Self, BufferSyncError> {
        if copy_length == 0 {
            return Err(BufferSyncError::EmptyCopy);
        }
        Ok(Self {
            copy_length,
            ranges: Vec::new(),
            whole_copy: false,
        })
    }

    pub fn copy_length(&self) -> usize {
        self.copy_length
    }

    pub fn ranges(&self) -> &[ByteRange] {
        &self.ranges
    }

    pub fn whole_copy(&self) -> bool {
        self.whole_copy
    }

    /// Record a use reaching `[offset, offset + length)` of
    /// the copy. A zero-length use reaches nothing and is a
    /// no-op. A two-plane texture use marks the whole copy
    /// (its range is still validated and recorded).
    pub fn add_use(
        &mut self,
        kind: CopyUseKind,
        offset: usize,
        length: usize,
    ) -> Result<(), BufferSyncError> {
        let end = offset
            .checked_add(length)
            .filter(|end| *end <= self.copy_length)
            .ok_or(BufferSyncError::OutOfBounds {
                offset,
                length,
                copy_length: self.copy_length,
            })?;
        if kind.reaches_whole_copy() {
            self.whole_copy = true;
        }
        if length == 0 {
            return Ok(());
        }
        debug_assert_eq!(end, offset + length);
        self.insert_range(ByteRange::new(offset, length));
        Ok(())
    }

    /// Record a buffer use: the buffer sits at `copy_offset`
    /// in the copy and reaches its own `length` bytes.
    pub fn add_buffer_use(
        &mut self,
        kind: CopyUseKind,
        copy_offset: usize,
        buffer: &MTLBuffer,
    ) -> Result<(), BufferSyncError> {
        self.add_use(kind, copy_offset, buffer.length)
    }

    /// A two-plane surface over this copy syncs the whole
    /// copy, whatever range the surface itself names.
    pub fn add_two_plane_surface_use(
        &mut self,
        copy_offset: usize,
        surface: &MTLBiplanarSurface,
    ) -> Result<(), BufferSyncError> {
        self.add_use(
            CopyUseKind::TwoPlaneTexture,
            copy_offset,
            surface.total_byte_size(),
        )
    }

    /// Mark the whole copy reached without naming a range
    /// (a two-plane texture whose plane layout is not in
    /// hand, for example).
    pub fn mark_whole_copy(&mut self) {
        self.whole_copy = true;
    }

    /// Forget all recorded uses. Call after a sync if the
    /// next submission's uses are recorded fresh.
    pub fn clear_uses(&mut self) {
        self.ranges.clear();
        self.whole_copy = false;
    }

    fn insert_range(&mut self, range: ByteRange) {
        // Merge with every overlapping or touching range.
        let mut merged = range;
        self.ranges.retain(|existing| {
            if existing.offset <= merged.end() && merged.offset <= existing.end() {
                let start = merged.offset.min(existing.offset);
                let end = merged.end().max(existing.end());
                merged.offset = start;
                merged.length = end - start;
                false
            } else {
                true
            }
        });
        let at = self
            .ranges
            .partition_point(|existing| existing.offset < merged.offset);
        self.ranges.insert(at, merged);
        // Cap: merge the adjacent pair adding the fewest
        // bytes (the smallest gap) until back at the cap.
        while self.ranges.len() > MAX_SYNC_RANGES {
            let mut best = 0usize;
            let mut best_gap = usize::MAX;
            for i in 0..self.ranges.len() - 1 {
                let gap = self.ranges[i + 1].offset - self.ranges[i].end();
                if gap < best_gap {
                    best_gap = gap;
                    best = i;
                }
            }
            let next = self.ranges.remove(best + 1);
            let cur = &mut self.ranges[best];
            cur.length = next.end() - cur.offset;
        }
    }

    /// The sync plan for the uses recorded so far.
    pub fn plan(&self) -> SyncPlan {
        if self.whole_copy {
            return SyncPlan {
                ranges: vec![ByteRange::new(0, self.copy_length)],
                total_bytes: self.copy_length,
                whole_copy: true,
                copy_length: self.copy_length,
            };
        }
        SyncPlan {
            total_bytes: self.ranges.iter().map(|r| r.length).sum(),
            ranges: self.ranges.clone(),
            whole_copy: false,
            copy_length: self.copy_length,
        }
    }

    /// Bytes a sync would compare/copy under the current plan.
    pub fn synced_bytes(&self) -> usize {
        self.plan().total_bytes
    }

    /// Run the plan as a compare-copy from `src` to `dst`:
    /// only the plan's ranges are compared, and only
    /// differing bytes inside them are written. Bytes
    /// outside the plan are neither read nor written.
    pub fn compare_copy(
        &self,
        src: &[u8],
        dst: &mut [u8],
    ) -> Result<CompareCopyOutcome, BufferSyncError> {
        for slice_length in [src.len(), dst.len()] {
            if slice_length < self.copy_length {
                return Err(BufferSyncError::ShortSlice {
                    slice_length,
                    copy_length: self.copy_length,
                });
            }
        }
        let plan = self.plan();
        let mut bytes_copied = 0usize;
        for range in &plan.ranges {
            for i in range.offset..range.end() {
                if dst[i] != src[i] {
                    dst[i] = src[i];
                    bytes_copied += 1;
                }
            }
        }
        Ok(CompareCopyOutcome {
            bytes_compared: plan.total_bytes,
            bytes_copied,
            range_count: plan.ranges.len(),
            whole_copy: plan.whole_copy,
        })
    }
}

/// Why a texture-over-Shared read did or did not copy in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyInReason {
    /// Host writes are unannounced: copy in per read.
    UnannouncedWrites,
    /// An announced host write changed the bytes.
    AnnouncedHostWrite,
    /// A GPU fill changed the contents since the last copy-in.
    GpuFill,
    /// Announced mode and nothing changed since the last copy-in.
    Unchanged,
    /// The backing is not a Shared block.
    NotShared,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CopyInDecision {
    pub copy_in: bool,
    pub reason: CopyInReason,
}

/// Host-write announcement state for one Shared block, and
/// the texture-over-it copy-in decision.
///
/// Default is unannounced: every read copies in. Once host
/// writes are announced, a read copies in only after an
/// announced write changed the bytes (or a GPU fill changed
/// the contents), and that copy-in consumes the mark.
#[derive(Debug, Clone, Default)]
pub struct SharedBlockSync {
    announced: bool,
    announcement_open: bool,
    pending_changed: bool,
    host_dirty: bool,
    gpu_unseen: bool,
    reads: u64,
    copy_ins: u64,
}

impl SharedBlockSync {
    /// Unannounced block: copy-in per read.
    pub fn new() -> Self {
        Self::default()
    }

    /// Block whose host writes are announced from the start.
    pub fn new_announced() -> Self {
        Self {
            announced: true,
            ..Self::default()
        }
    }

    pub fn host_writes_announced(&self) -> bool {
        self.announced
    }

    pub fn host_dirty(&self) -> bool {
        self.host_dirty
    }

    pub fn reads(&self) -> u64 {
        self.reads
    }

    pub fn copy_ins(&self) -> u64 {
        self.copy_ins
    }

    /// Switch announcement mode. Switching to announced does
    /// not retroactively dirty the block; the next announced
    /// write (or an explicit initial copy-in announcement)
    /// drives the next copy-in.
    pub fn set_host_writes_announced(&mut self, announced: bool) {
        self.announced = announced;
        if !announced {
            self.announcement_open = false;
            self.pending_changed = false;
        }
    }

    /// Begin an announced host write
    /// (`announce_host_writes`). Enables announced mode.
    /// Pair with [`Self::host_writes_done`] or
    /// [`Self::host_writes_done_changed`]; writes observed
    /// through [`Self::note_host_write`] inside the bracket
    /// decide whether the bytes changed.
    pub fn announce_host_writes(&mut self) {
        self.announced = true;
        self.announcement_open = true;
        self.pending_changed = false;
    }

    /// End an announced host write (`host_writes_done`).
    /// The block is dirty only if a noted write inside the
    /// bracket changed its bytes.
    pub fn host_writes_done(&mut self) {
        if self.announcement_open && self.pending_changed {
            self.host_dirty = true;
        }
        self.announcement_open = false;
        self.pending_changed = false;
    }

    /// End an announced host write with the caller's own
    /// changed verdict, for callers that compared the bytes
    /// themselves and did not note each write.
    pub fn host_writes_done_changed(&mut self, changed: bool) {
        self.announced = true;
        self.announcement_open = false;
        self.pending_changed = false;
        if changed {
            self.host_dirty = true;
        }
    }

    /// One-shot announced host write with a changed verdict.
    pub fn announce_host_write(&mut self, changed: bool) {
        self.announce_host_writes();
        self.host_writes_done_changed(changed);
    }

    /// The initial copy-in of a buffer is announced too:
    /// the first read copies in once, later reads do not.
    pub fn announce_initial_copy_in(&mut self) {
        self.announced = true;
        self.host_dirty = true;
    }

    /// Observe a host write. Inside an announcement bracket
    /// it feeds the bracket's changed verdict. In announced
    /// mode outside a bracket the write is known to the
    /// tracker, so it dirties directly. In unannounced mode
    /// it changes nothing: reads copy in regardless.
    pub fn note_host_write(&mut self, changed: bool) {
        if !changed {
            return;
        }
        if self.announcement_open {
            self.pending_changed = true;
        } else if self.announced {
            self.host_dirty = true;
        }
    }

    /// A GPU fill changed the block's contents. This does
    /// not mark the block host-dirty; the texture has not
    /// seen the filled contents, so the next announced-mode
    /// read copies in once. Repeated fills before a read
    /// still copy in once.
    pub fn note_gpu_fill(&mut self) {
        self.gpu_unseen = true;
    }

    /// Decide (and record) one texture read over this block.
    /// A copy-in consumes the dirty marks.
    pub fn texture_read(&mut self) -> CopyInDecision {
        self.reads += 1;
        let decision = if !self.announced {
            CopyInDecision {
                copy_in: true,
                reason: CopyInReason::UnannouncedWrites,
            }
        } else if self.host_dirty {
            CopyInDecision {
                copy_in: true,
                reason: CopyInReason::AnnouncedHostWrite,
            }
        } else if self.gpu_unseen {
            CopyInDecision {
                copy_in: true,
                reason: CopyInReason::GpuFill,
            }
        } else {
            CopyInDecision {
                copy_in: false,
                reason: CopyInReason::Unchanged,
            }
        };
        if decision.copy_in {
            self.copy_ins += 1;
            self.host_dirty = false;
            self.gpu_unseen = false;
        }
        decision
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_buffer_in_large_copy_syncs_only_its_bytes() {
        let mut tracker = CopySyncTracker::new(1 << 20).unwrap();
        tracker.add_use(CopyUseKind::ShaderSlot, 4096, 256).unwrap();
        let plan = tracker.plan();
        assert_eq!(plan.total_bytes, 256);
        assert_eq!(plan.ranges, vec![ByteRange::new(4096, 256)]);
        assert!(!plan.whole_copy);
    }

    #[test]
    fn overlapping_and_touching_uses_merge_exactly() {
        let mut tracker = CopySyncTracker::new(1024).unwrap();
        tracker.add_use(CopyUseKind::IndexBuffer, 100, 50).unwrap();
        tracker
            .add_use(CopyUseKind::IndirectBuffer, 150, 50)
            .unwrap();
        tracker.add_use(CopyUseKind::Synchronize, 120, 10).unwrap();
        assert_eq!(tracker.plan().ranges, vec![ByteRange::new(100, 100)]);
        assert_eq!(tracker.synced_bytes(), 100);
    }

    #[test]
    fn every_buffer_use_kind_reaches_only_its_bytes() {
        for kind in [
            CopyUseKind::ShaderSlot,
            CopyUseKind::IndexBuffer,
            CopyUseKind::IndirectBuffer,
            CopyUseKind::TessellationFactorBuffer,
            CopyUseKind::VisibilityResultBuffer,
            CopyUseKind::Synchronize,
            CopyUseKind::TextureOverBuffer,
        ] {
            let mut tracker = CopySyncTracker::new(8192).unwrap();
            tracker.add_use(kind, 2048, 64).unwrap();
            assert_eq!(tracker.synced_bytes(), 64, "{kind:?}");
            assert!(!tracker.plan().whole_copy, "{kind:?}");
        }
    }

    #[test]
    fn over_cap_ranges_merge_least_inflating_and_stay_bounded() {
        // 200 disjoint 16-byte ranges, 1024 apart, except one
        // close pair 16 bytes apart: cap merges must prefer
        // the small gaps and never reach the whole copy.
        let copy_length = 200 * 1024;
        let mut tracker = CopySyncTracker::new(copy_length).unwrap();
        for i in 0..200 {
            tracker
                .add_use(CopyUseKind::ShaderSlot, i * 1024, 16)
                .unwrap();
        }
        let plan = tracker.plan();
        assert_eq!(plan.ranges.len(), MAX_SYNC_RANGES);
        assert!(!plan.whole_copy);
        // 200 ranges -> 64 needs 136 merges, each adding the
        // then-smallest gap. All gaps start at 1008, so the
        // added bytes are at most 136 * 1008 on top of the
        // 3200 used bytes, far below the whole copy.
        assert_eq!(plan.total_bytes, 200 * 16 + 136 * 1008);
        assert!(plan.total_bytes < copy_length);
        // Sorted, disjoint, non-touching.
        for pair in plan.ranges.windows(2) {
            assert!(pair[0].end() < pair[1].offset);
        }
    }

    #[test]
    fn cap_merge_prefers_the_smallest_gap() {
        let mut tracker = CopySyncTracker::new(1 << 20).unwrap();
        // Fill the cap with ranges 4096 apart.
        for i in 0..MAX_SYNC_RANGES {
            tracker
                .add_use(CopyUseKind::ShaderSlot, i * 4096, 16)
                .unwrap();
        }
        // One more range 16 bytes after the first: merging it
        // with its neighbour adds 16 bytes, every other merge
        // adds 4080. The plan must take the cheap merge.
        tracker.add_use(CopyUseKind::ShaderSlot, 32, 16).unwrap();
        let plan = tracker.plan();
        assert_eq!(plan.ranges.len(), MAX_SYNC_RANGES);
        assert_eq!(plan.ranges[0], ByteRange::new(0, 48));
        assert_eq!(plan.total_bytes, MAX_SYNC_RANGES * 16 + 16 + 16);
    }

    #[test]
    fn two_plane_texture_syncs_whole_copy() {
        let mut tracker = CopySyncTracker::new(65536).unwrap();
        tracker.add_use(CopyUseKind::ShaderSlot, 0, 256).unwrap();
        tracker
            .add_use(CopyUseKind::TwoPlaneTexture, 8192, 4096)
            .unwrap();
        let plan = tracker.plan();
        assert!(plan.whole_copy);
        assert_eq!(plan.total_bytes, 65536);
        assert_eq!(plan.ranges, vec![ByteRange::new(0, 65536)]);
    }

    #[test]
    fn use_outside_copy_is_refused() {
        let mut tracker = CopySyncTracker::new(1024).unwrap();
        assert_eq!(
            tracker.add_use(CopyUseKind::ShaderSlot, 1000, 25),
            Err(BufferSyncError::OutOfBounds {
                offset: 1000,
                length: 25,
                copy_length: 1024,
            })
        );
        assert_eq!(tracker.synced_bytes(), 0);
    }

    #[test]
    fn compare_copy_touches_only_planned_ranges() {
        let mut tracker = CopySyncTracker::new(4096).unwrap();
        tracker.add_use(CopyUseKind::IndexBuffer, 100, 16).unwrap();
        let mut src = vec![0u8; 4096];
        src[100] = 7;
        src[2000] = 9; // outside the plan: must not move
        let mut dst = vec![0u8; 4096];
        let outcome = tracker.compare_copy(&src, &mut dst).unwrap();
        assert_eq!(outcome.bytes_compared, 16);
        assert_eq!(outcome.bytes_copied, 1);
        assert_eq!(dst[100], 7);
        assert_eq!(dst[2000], 0);
    }

    #[test]
    fn announced_pattern_is_1_1_1_0() {
        let mut block = SharedBlockSync::new_announced();
        let mut counts = Vec::new();
        // Announced write, another announced write, GPU fill,
        // no write: one read after each.
        block.announce_host_write(true);
        counts.push(block.texture_read().copy_in as u64);
        block.announce_host_write(true);
        counts.push(block.texture_read().copy_in as u64);
        block.note_gpu_fill();
        counts.push(block.texture_read().copy_in as u64);
        counts.push(block.texture_read().copy_in as u64);
        assert_eq!(counts, vec![1, 1, 1, 0]);
        assert_eq!(block.copy_ins(), 3);
        assert_eq!(block.reads(), 4);
    }

    #[test]
    fn unannounced_copies_in_per_read() {
        let mut block = SharedBlockSync::new();
        let counts: Vec<u64> = (0..4)
            .map(|_| block.texture_read().copy_in as u64)
            .collect();
        assert_eq!(counts, vec![1, 1, 1, 1]);
        assert_eq!(block.copy_ins(), 4);
    }

    #[test]
    fn announced_write_without_change_copies_nothing() {
        let mut block = SharedBlockSync::new_announced();
        block.announce_host_writes();
        block.note_host_write(false);
        block.host_writes_done();
        let decision = block.texture_read();
        assert!(!decision.copy_in);
        assert_eq!(decision.reason, CopyInReason::Unchanged);
    }

    #[test]
    fn bracketed_write_notes_drive_the_verdict() {
        let mut block = SharedBlockSync::new_announced();
        block.announce_host_writes();
        block.note_host_write(true);
        block.host_writes_done();
        assert!(block.host_dirty());
        assert!(block.texture_read().copy_in);
        assert!(!block.texture_read().copy_in);
    }

    #[test]
    fn gpu_fill_is_not_host_dirty_and_copies_once() {
        let mut block = SharedBlockSync::new_announced();
        block.note_gpu_fill();
        block.note_gpu_fill();
        assert!(!block.host_dirty());
        let first = block.texture_read();
        assert!(first.copy_in);
        assert_eq!(first.reason, CopyInReason::GpuFill);
        assert!(!block.texture_read().copy_in);
    }

    #[test]
    fn initial_copy_in_is_announced_once() {
        let mut block = SharedBlockSync::new();
        block.announce_initial_copy_in();
        assert!(block.texture_read().copy_in);
        assert!(!block.texture_read().copy_in);
    }
}
