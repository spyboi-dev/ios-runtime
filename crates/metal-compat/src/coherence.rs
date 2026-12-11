//! Written-range coherence for Shared (host-visible) memory.
//!
//! Metal `Shared` storage is one memory both CPU and GPU touch.
//! On a Vulkan device whose host-visible memory type is also
//! `HOST_COHERENT` that sharing is free. On a device with only
//! non-coherent host-visible memory the sharing needs explicit
//! cache maintenance: `vkFlushMappedMemoryRanges` after CPU
//! writes the GPU will read, and `vkInvalidateMappedMemoryRanges`
//! before CPU reads of ranges the GPU wrote. Invalidating
//! everything on every completion is correct but wasteful: a
//! read-only sampled texture invalidates its whole block for
//! nothing.
//!
//! This module tracks, per command buffer, which Shared blocks
//! and byte ranges the recorded work actually writes. Writes are
//! recorded at explicit write sites (blits, render and compute
//! passes, buffer slots bound writable, `use_resource` with
//! write access), never inferred after the fact. The tracker
//! then plans the exact flush and invalidate ranges for
//! non-coherent blocks: flush covers CPU-written ranges this
//! command buffer reads, invalidate covers only ranges this
//! command buffer wrote. A block that is only read plans zero
//! invalidate calls and zero invalidate bytes.
//!
//! The public queries (`reads_unbound`, `writes_unbound`,
//! `wrote_block`) answer conservatively: while the command
//! buffer is committed, while an encoder is open, or after an
//! unbound write they return `true`, because in those states
//! the recorded set cannot prove a negative. The sync planner
//! uses the recorded ranges and the raw unbound flags instead,
//! so completion sync stays exact even though the queries are
//! conservative. Tracking runs identically on coherent and
//! non-coherent devices; coherence only changes what the
//! planner emits (nothing, for coherent blocks).
//!
//! Semantics follow the written-range coherence shape in
//! `docs/reference/metal2vulkan.md` (round 39): explicit write
//! sites record Shared writes, heap-placed textures resolve to
//! their heap block, and read-only sampled textures trigger no
//! invalidation.

use std::collections::{BTreeMap, BTreeSet};

/// Identifies one Shared backing block: a standalone resource's
/// own allocation, or a heap block several resources are placed
/// in.
pub type SharedBlockId = u32;

/// Size sentinel for "to the end of the block". Planners clamp
/// it to the block size (or keep it when the size is unknown,
/// which the Vulkan layer turns into `VK_WHOLE_SIZE`).
pub const WHOLE_BLOCK: u64 = u64::MAX;

/// One contiguous byte range inside a block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct ByteRange {
    pub offset: u64,
    pub size: u64,
}

impl ByteRange {
    pub fn new(offset: u64, size: u64) -> Self {
        Self { offset, size }
    }

    /// Exclusive end, saturating at `u64::MAX`.
    pub fn end(&self) -> u64 {
        self.offset.saturating_add(self.size)
    }

    pub fn is_empty(&self) -> bool {
        self.size == 0
    }

    pub fn intersects(&self, other: &ByteRange) -> bool {
        !self.is_empty()
            && !other.is_empty()
            && self.offset < other.end()
            && other.offset < self.end()
    }

    /// The overlap of two ranges, when they intersect.
    pub fn intersection(&self, other: &ByteRange) -> Option<ByteRange> {
        if !self.intersects(other) {
            return None;
        }
        let offset = self.offset.max(other.offset);
        let end = self.end().min(other.end());
        Some(ByteRange::new(offset, end - offset))
    }
}

/// Merge overlapping or touching ranges into a minimal sorted
/// set. Empty ranges drop out.
pub fn merge_ranges(ranges: &[ByteRange]) -> Vec<ByteRange> {
    let mut sorted: Vec<ByteRange> = ranges.iter().copied().filter(|r| !r.is_empty()).collect();
    sorted.sort_by_key(|r| r.offset);
    let mut merged: Vec<ByteRange> = Vec::with_capacity(sorted.len());
    for range in sorted {
        match merged.last_mut() {
            Some(last) if range.offset <= last.end() => {
                let end = last.end().max(range.end());
                last.size = end - last.offset;
            }
            _ => merged.push(range),
        }
    }
    merged
}

/// Align a range to the device `nonCoherentAtomSize` the way
/// Vulkan requires for flush and invalidate: the offset rounds
/// down to an atom multiple and the end rounds up, clamped to
/// the block size. An atom of 0 or 1 only clamps. A range
/// starting at or past the block end becomes empty.
pub fn align_range(range: ByteRange, atom: u64, block_size: u64) -> ByteRange {
    if range.is_empty() || range.offset >= block_size {
        return ByteRange::new(range.offset.min(block_size), 0);
    }
    let atom = atom.max(1);
    let offset = range.offset - range.offset % atom;
    let end = range.end().min(block_size);
    let aligned_end = if end >= block_size {
        block_size
    } else {
        end.div_ceil(atom).saturating_mul(atom).min(block_size)
    };
    ByteRange::new(offset, aligned_end.saturating_sub(offset))
}

/// Align every range, then merge: alignment can make disjoint
/// ranges touch.
pub fn align_ranges(ranges: &[ByteRange], atom: u64, block_size: u64) -> Vec<ByteRange> {
    let aligned: Vec<ByteRange> = ranges
        .iter()
        .map(|r| align_range(*r, atom, block_size))
        .collect();
    merge_ranges(&aligned)
}

/// Where a resource sits inside a Shared block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SharedPlacement {
    pub block: SharedBlockId,
    pub offset: u64,
}

/// A byte range inside one Shared block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SharedRange {
    pub block: SharedBlockId,
    pub offset: u64,
    pub size: u64,
}

impl SharedRange {
    pub fn new(block: SharedBlockId, offset: u64, size: u64) -> Self {
        Self {
            block,
            offset,
            size,
        }
    }

    pub fn byte_range(&self) -> ByteRange {
        ByteRange::new(self.offset, self.size)
    }

    /// A subrange starting `offset` bytes into this range,
    /// clamped to what remains.
    pub fn subrange(&self, offset: u64, size: u64) -> SharedRange {
        let start = offset.min(self.size);
        let size = size.min(self.size - start);
        SharedRange::new(self.block, self.offset.saturating_add(start), size)
    }
}

/// What the planner needs to know about one block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockInfo {
    pub size: u64,
    pub coherent: bool,
}

/// Counters for applied flush and invalidate work: one call
/// per non-empty range batch, bytes summed over the ranges.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct SyncStats {
    pub flush_calls: u64,
    pub flush_bytes: u64,
    pub invalidate_calls: u64,
    pub invalidate_bytes: u64,
}

impl SyncStats {
    pub fn record_flush(&mut self, ranges: &[SharedRange]) {
        if ranges.is_empty() {
            return;
        }
        self.flush_calls += 1;
        self.flush_bytes += ranges.iter().map(|r| r.size).sum::<u64>();
    }

    pub fn record_invalidate(&mut self, ranges: &[SharedRange]) {
        if ranges.is_empty() {
            return;
        }
        self.invalidate_calls += 1;
        self.invalidate_bytes += ranges.iter().map(|r| r.size).sum::<u64>();
    }
}

/// The flush and invalidate ranges one command buffer needs on
/// non-coherent blocks. Coherent blocks never appear here.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SyncPlan {
    pub flush: Vec<SharedRange>,
    pub invalidate: Vec<SharedRange>,
}

impl SyncPlan {
    pub fn is_empty(&self) -> bool {
        self.flush.is_empty() && self.invalidate.is_empty()
    }

    pub fn flush_bytes(&self) -> u64 {
        self.flush.iter().map(|r| r.size).sum()
    }

    pub fn invalidate_bytes(&self) -> u64 {
        self.invalidate.iter().map(|r| r.size).sum()
    }
}

/// Per-command-buffer record of Shared reads and writes.
///
/// Recording happens at encode time on coherent and
/// non-coherent devices alike, so a device change never needs
/// a different encode path. The conservative queries and the
/// exact planner read the same record.
#[derive(Debug, Default)]
pub struct CoherenceTracker {
    written: BTreeMap<SharedBlockId, Vec<ByteRange>>,
    read: BTreeMap<SharedBlockId, Vec<ByteRange>>,
    declared_read_blocks: BTreeSet<SharedBlockId>,
    reads_unbound_flag: bool,
    writes_unbound_flag: bool,
    open_encoders: u32,
    committed: bool,
}

impl CoherenceTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record a GPU write of `range` (a blit destination, a
    /// render attachment, a writable compute slot, a
    /// `use_resource` write declaration).
    pub fn record_write(&mut self, range: SharedRange) {
        if range.size == 0 {
            return;
        }
        let ranges = self.written.entry(range.block).or_default();
        ranges.push(range.byte_range());
        *ranges = merge_ranges(ranges);
    }

    /// Record a GPU read of `range` (a blit source, a sampled
    /// texture, a vertex buffer, a read slot).
    pub fn record_read(&mut self, range: SharedRange) {
        if range.size == 0 {
            return;
        }
        let ranges = self.read.entry(range.block).or_default();
        ranges.push(range.byte_range());
        *ranges = merge_ranges(ranges);
    }

    /// Record a write whose target block is unknown (a pass
    /// with no bound attachment, a dispatch with no bound
    /// slots). Every `wrote_block` answer becomes conservative
    /// and per-block invalidate planning falls back to the
    /// whole block.
    pub fn record_unbound_write(&mut self) {
        self.writes_unbound_flag = true;
    }

    /// Record a read whose source block is unknown. Flush
    /// planning falls back to every CPU-written range.
    pub fn record_unbound_read(&mut self) {
        self.reads_unbound_flag = true;
    }

    /// Declare that this command buffer reads `block` without
    /// naming byte ranges (the `declare_read_block` contract):
    /// the block joins the read set, so CPU-written ranges in
    /// it flush, and it invalidates nothing unless also
    /// written.
    pub fn declare_read_block(&mut self, block: SharedBlockId) {
        self.declared_read_blocks.insert(block);
    }

    pub fn encoder_opened(&mut self) {
        self.open_encoders = self.open_encoders.saturating_add(1);
    }

    pub fn encoder_closed(&mut self) {
        self.open_encoders = self.open_encoders.saturating_sub(1);
    }

    pub fn set_committed(&mut self) {
        self.committed = true;
    }

    pub fn is_committed(&self) -> bool {
        self.committed
    }

    pub fn open_encoders(&self) -> u32 {
        self.open_encoders
    }

    /// State in which the recorded set cannot prove a
    /// negative: work is still being encoded, or the buffer
    /// is already committed and its writes may be in flight.
    fn uncertain(&self) -> bool {
        self.committed || self.open_encoders > 0
    }

    /// Whether this command buffer may read Shared memory
    /// outside its recorded read set. Conservative: `true`
    /// while committed, while an encoder is open, or after an
    /// unbound read.
    pub fn reads_unbound(&self) -> bool {
        self.uncertain() || self.reads_unbound_flag
    }

    /// Whether this command buffer may write Shared memory
    /// outside its recorded written set. Conservative:
    /// `true` while committed, while an encoder is open, or
    /// after an unbound write.
    pub fn writes_unbound(&self) -> bool {
        self.uncertain() || self.writes_unbound_flag
    }

    /// Whether this command buffer wrote `block`. Conservative:
    /// `true` while committed, while an encoder is open, or
    /// after an unbound write (the write may have landed in
    /// any block); otherwise exact against the recorded set.
    pub fn wrote_block(&self, block: SharedBlockId) -> bool {
        self.uncertain()
            || self.writes_unbound_flag
            || self.written.contains_key(&block)
    }

    /// Whether this command buffer reads `block`, with the
    /// same conservative rules as `wrote_block`.
    pub fn read_block(&self, block: SharedBlockId) -> bool {
        self.uncertain()
            || self.reads_unbound_flag
            || self.declared_read_blocks.contains(&block)
            || self.read.contains_key(&block)
    }

    /// The raw unbound-write flag, without the committed or
    /// encoder-open conservatism. The planner reads this.
    pub fn raw_writes_unbound(&self) -> bool {
        self.writes_unbound_flag
    }

    /// The raw unbound-read flag. The planner reads this.
    pub fn raw_reads_unbound(&self) -> bool {
        self.reads_unbound_flag
    }

    /// Recorded written ranges for `block`, merged and sorted.
    pub fn written_ranges(&self, block: SharedBlockId) -> &[ByteRange] {
        self.written.get(&block).map_or(&[], Vec::as_slice)
    }

    /// Recorded read ranges for `block`, merged and sorted.
    pub fn read_ranges(&self, block: SharedBlockId) -> &[ByteRange] {
        self.read.get(&block).map_or(&[], Vec::as_slice)
    }

    /// Every block with a recorded write.
    pub fn written_blocks(&self) -> Vec<SharedBlockId> {
        self.written.keys().copied().collect()
    }

    /// Every block in the read set (recorded reads plus
    /// declared read blocks).
    pub fn read_blocks(&self) -> Vec<SharedBlockId> {
        let mut blocks: BTreeSet<SharedBlockId> = self.read.keys().copied().collect();
        blocks.extend(self.declared_read_blocks.iter().copied());
        blocks.into_iter().collect()
    }

    /// Invalidate ranges for one block: the recorded written
    /// ranges aligned to `atom`, or the whole block after an
    /// unbound write. Empty for coherent blocks and for blocks
    /// this command buffer only read. An unknown block is
    /// treated as non-coherent with unknown size, so its
    /// written ranges still invalidate (safe direction).
    pub fn invalidate_plan_for(
        &self,
        block: SharedBlockId,
        atom: u64,
        info: Option<BlockInfo>,
    ) -> Vec<SharedRange> {
        if let Some(info) = info {
            if info.coherent {
                return Vec::new();
            }
        }
        let block_size = info.map_or(WHOLE_BLOCK, |i| i.size);
        let ranges: Vec<ByteRange> = if self.writes_unbound_flag {
            vec![ByteRange::new(0, block_size)]
        } else {
            self.written_ranges(block).to_vec()
        };
        align_ranges(&ranges, atom, block_size)
            .into_iter()
            .map(|r| SharedRange::new(block, r.offset, r.size))
            .collect()
    }

    /// Invalidate ranges for every block this command buffer
    /// wrote. After an unbound write the written set is
    /// unknowable, so this covers recorded blocks only;
    /// per-block planning (`invalidate_plan_for`) is the path
    /// that falls back to whole blocks.
    pub fn invalidate_plan(
        &self,
        atom: u64,
        block_info: impl Fn(SharedBlockId) -> Option<BlockInfo>,
    ) -> Vec<SharedRange> {
        let mut plan = Vec::new();
        for block in self.written_blocks() {
            plan.extend(self.invalidate_plan_for(block, atom, block_info(block)));
        }
        plan
    }

    /// Flush ranges: the parts of `cpu_written` this command
    /// buffer will read on the GPU, aligned to `atom`.
    /// Recorded reads intersect exactly; a declared read block
    /// flushes its whole CPU-written ranges; an unbound read
    /// flushes everything CPU-written. Coherent blocks flush
    /// nothing.
    pub fn flush_plan(
        &self,
        cpu_written: &[SharedRange],
        atom: u64,
        block_info: impl Fn(SharedBlockId) -> Option<BlockInfo>,
    ) -> Vec<SharedRange> {
        let mut per_block: BTreeMap<SharedBlockId, Vec<ByteRange>> = BTreeMap::new();
        for cpu in cpu_written {
            if cpu.size == 0 {
                continue;
            }
            if let Some(info) = block_info(cpu.block) {
                if info.coherent {
                    continue;
                }
            }
            let cpu_range = cpu.byte_range();
            let pieces: Vec<ByteRange> = if self.reads_unbound_flag
                || self.declared_read_blocks.contains(&cpu.block)
            {
                vec![cpu_range]
            } else {
                self.read_ranges(cpu.block)
                    .iter()
                    .filter_map(|r| r.intersection(&cpu_range))
                    .collect()
            };
            per_block.entry(cpu.block).or_default().extend(pieces);
        }
        let mut plan = Vec::new();
        for (block, ranges) in per_block {
            let block_size = block_info(block).map_or(WHOLE_BLOCK, |i| i.size);
            for range in align_ranges(&ranges, atom, block_size) {
                plan.push(SharedRange::new(block, range.offset, range.size));
            }
        }
        plan
    }

    /// The full sync plan for this command buffer: flush
    /// `cpu_written` ranges the GPU reads, invalidate ranges
    /// the GPU wrote.
    pub fn sync_plan(
        &self,
        cpu_written: &[SharedRange],
        atom: u64,
        block_info: impl Fn(SharedBlockId) -> Option<BlockInfo>,
    ) -> SyncPlan {
        SyncPlan {
            flush: self.flush_plan(cpu_written, atom, &block_info),
            invalidate: self.invalidate_plan(atom, &block_info),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noncoherent(size: u64) -> Option<BlockInfo> {
        Some(BlockInfo {
            size,
            coherent: false,
        })
    }

    fn coherent(size: u64) -> Option<BlockInfo> {
        Some(BlockInfo {
            size,
            coherent: true,
        })
    }

    #[test]
    fn merge_and_align_ranges() {
        let merged = merge_ranges(&[
            ByteRange::new(64, 32),
            ByteRange::new(0, 32),
            ByteRange::new(32, 32),
            ByteRange::new(512, 0),
        ]);
        assert_eq!(merged, vec![ByteRange::new(0, 96)]);

        // Atom 64: offset rounds down, end rounds up.
        assert_eq!(
            align_range(ByteRange::new(100, 50), 64, 4096),
            ByteRange::new(64, 128)
        );
        // End clamps to the block size instead of rounding past it.
        assert_eq!(
            align_range(ByteRange::new(4000, 200), 64, 4096),
            ByteRange::new(3968, 128)
        );
        // Past-the-end and empty ranges stay empty.
        assert_eq!(align_range(ByteRange::new(8192, 16), 64, 4096).size, 0);
        assert_eq!(align_range(ByteRange::new(0, 0), 64, 4096).size, 0);
        // Alignment can merge neighbours.
        assert_eq!(
            align_ranges(
                &[ByteRange::new(10, 10), ByteRange::new(70, 10)],
                64,
                4096
            ),
            vec![ByteRange::new(0, 128)]
        );
    }

    #[test]
    fn read_only_block_invalidates_nothing() {
        let mut tracker = CoherenceTracker::new();
        tracker.record_read(SharedRange::new(7, 0, 4096));
        tracker.declare_read_block(7);
        let plan = tracker.invalidate_plan_for(7, 64, noncoherent(4096));
        assert!(plan.is_empty());
        let mut stats = SyncStats::default();
        stats.record_invalidate(&plan);
        assert_eq!(stats.invalidate_calls, 0);
        assert_eq!(stats.invalidate_bytes, 0);
        assert!(!tracker.wrote_block(7));
        assert!(tracker.read_block(7));
    }

    #[test]
    fn written_ranges_invalidate_exactly() {
        let mut tracker = CoherenceTracker::new();
        tracker.record_write(SharedRange::new(3, 100, 50));
        tracker.record_write(SharedRange::new(3, 1000, 24));
        tracker.record_write(SharedRange::new(4, 0, 4096));
        // Block 3: only the two written spans, atom-aligned.
        let plan3 = tracker.invalidate_plan_for(3, 64, noncoherent(4096));
        assert_eq!(
            plan3,
            vec![
                SharedRange::new(3, 64, 128),
                SharedRange::new(3, 960, 128),
            ]
        );
        // Coherent blocks never invalidate, even when written.
        assert!(tracker.invalidate_plan_for(4, 64, coherent(4096)).is_empty());
        // Whole-plan covers written blocks only.
        let plan = tracker.invalidate_plan(64, |b| match b {
            3 => noncoherent(4096),
            _ => coherent(4096),
        });
        assert_eq!(plan, plan3);
        assert!(tracker.wrote_block(3));
        assert!(!tracker.wrote_block(9));
    }

    #[test]
    fn flush_covers_only_cpu_written_ranges_the_gpu_reads() {
        let mut tracker = CoherenceTracker::new();
        tracker.record_read(SharedRange::new(5, 0, 128));
        let cpu_written = [
            SharedRange::new(5, 64, 256),
            SharedRange::new(6, 0, 512),
        ];
        let plan = tracker.flush_plan(&cpu_written, 64, |_| noncoherent(4096));
        // Block 5: intersection of CPU-written 64..320 with GPU
        // read 0..128 is 64..128. Block 6 is never read.
        assert_eq!(plan, vec![SharedRange::new(5, 64, 64)]);

        // A declared read block flushes its whole CPU-written range.
        tracker.declare_read_block(6);
        let plan = tracker.flush_plan(&cpu_written, 64, |_| noncoherent(4096));
        assert_eq!(
            plan,
            vec![
                SharedRange::new(5, 64, 64),
                SharedRange::new(6, 0, 512),
            ]
        );

        // Coherent blocks flush nothing.
        let plan = tracker.flush_plan(&cpu_written, 64, |_| coherent(4096));
        assert!(plan.is_empty());
    }

    #[test]
    fn conservative_queries_and_unbound_fallbacks() {
        let mut tracker = CoherenceTracker::new();
        assert!(!tracker.reads_unbound());
        assert!(!tracker.writes_unbound());
        assert!(!tracker.wrote_block(1));

        tracker.encoder_opened();
        assert!(tracker.reads_unbound());
        assert!(tracker.writes_unbound());
        assert!(tracker.wrote_block(1));
        tracker.encoder_closed();
        assert!(!tracker.wrote_block(1));

        tracker.record_unbound_write();
        assert!(tracker.writes_unbound());
        assert!(tracker.wrote_block(42));
        // Unbound write: per-block invalidate falls back to the
        // whole block, read-only or not.
        let plan = tracker.invalidate_plan_for(42, 64, noncoherent(2048));
        assert_eq!(plan, vec![SharedRange::new(42, 0, 2048)]);

        let mut committed = CoherenceTracker::new();
        committed.record_write(SharedRange::new(2, 0, 64));
        committed.set_committed();
        assert!(committed.reads_unbound());
        assert!(committed.writes_unbound());
        assert!(committed.wrote_block(99));
        // The planner still uses recorded ranges after commit.
        let plan = committed.invalidate_plan_for(2, 64, noncoherent(4096));
        assert_eq!(plan, vec![SharedRange::new(2, 0, 64)]);
        assert!(committed.invalidate_plan_for(99, 64, noncoherent(4096)).is_empty());
    }

    #[test]
    fn unbound_read_flushes_everything_cpu_written() {
        let mut tracker = CoherenceTracker::new();
        tracker.record_unbound_read();
        let cpu_written = [SharedRange::new(8, 100, 50)];
        let plan = tracker.flush_plan(&cpu_written, 64, |_| noncoherent(4096));
        assert_eq!(plan, vec![SharedRange::new(8, 64, 128)]);
    }
}
