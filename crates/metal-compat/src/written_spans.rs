//! Written-span tracking for texture-over-buffer coherence.
//!
//! While a texture view over a buffer lives, every draw and
//! dispatch that writes through it records the byte spans it
//! wrote, so the buffer side knows exactly which ranges need
//! coherence work when the texture is released or read back.
//! Recording runs per write on the hot path, so it is built
//! around two costs (metal2vulkan round 48 semantics, oracle
//! only; `docs/reference/metal2vulkan.md`):
//!
//! - Keys are block numbers / addresses, hashed with
//!   [`AddressHasher`]: integer keys mixed so the low bucket
//!   bits depend on every input bit. A byte-wise hash puts all
//!   block numbers below 2^24 in one bucket; std SipHash is
//!   correct but costs far more per write than the record
//!   itself.
//! - A last-eight recent-span cache: a repeat write of a span
//!   recorded within the last eight records returns after a
//!   linear scan, with no hash, no map lookup, and no
//!   allocation. Draws/dispatches in a frame overwhelmingly
//!   rewrite the same few spans.
//!
//! Per block, spans form a coalesced set: overlapping or
//! meeting spans merge into one, so the set stays sorted,
//! disjoint, and non-touching. Clearing a block (texture
//! destroyed, coherence settled) also drops its recent-cache
//! entries, so a later identical write records afresh instead
//! of taking a stale fast path.

use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};

/// Block identity: a buffer/texture allocation number or its
/// host address. Either way an integer key.
pub type BlockId = u64;

/// Recent-span cache capacity: the last eight recorded writes.
pub const RECENT_SPAN_CAPACITY: usize = 8;

/// Half-open byte span `[start, end)` within one block.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Span {
    pub start: u64,
    pub end: u64,
}

impl Span {
    pub fn new(start: u64, end: u64) -> Self {
        debug_assert!(start <= end, "span start {start} past end {end}");
        Self { start, end }
    }

    pub fn len(&self) -> u64 {
        self.end.saturating_sub(self.start)
    }

    pub fn is_empty(&self) -> bool {
        self.start >= self.end
    }

    /// `self` ends exactly where `other` begins: no gap, no
    /// overlap. Meeting spans coalesce in the set.
    pub fn meets(&self, other: &Span) -> bool {
        self.end == other.start
    }

    /// `self` lies entirely before `other` with a gap between.
    pub fn is_before(&self, other: &Span) -> bool {
        self.end < other.start
    }

    /// `self` lies entirely after `other` with a gap between.
    pub fn is_after(&self, other: &Span) -> bool {
        self.start > other.end
    }

    pub fn overlaps(&self, other: &Span) -> bool {
        self.start < other.end && other.start < self.end
    }

    /// Overlap or meeting: the two spans form one contiguous
    /// written range.
    pub fn touches(&self, other: &Span) -> bool {
        self.start <= other.end && other.start <= self.end
    }

    pub fn relation(&self, other: &Span) -> SpanRelation {
        if self.is_before(other) {
            SpanRelation::Before
        } else if self.meets(other) {
            SpanRelation::Meets
        } else if other.meets(self) {
            SpanRelation::MetBy
        } else if self.is_after(other) {
            SpanRelation::After
        } else {
            SpanRelation::Overlaps
        }
    }

    fn union(&self, other: &Span) -> Span {
        Span::new(self.start.min(other.start), self.end.max(other.end))
    }

    fn intersection(&self, other: &Span) -> Option<Span> {
        let span = Span::new(self.start.max(other.start), self.end.min(other.end));
        (!span.is_empty()).then_some(span)
    }
}

/// Positional relation between two spans.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpanRelation {
    Before,
    Meets,
    Overlaps,
    MetBy,
    After,
}

/// Hasher for integer block keys. SplitMix64 finalizer: every
/// output bit, including the low bits a hash table uses for
/// bucket selection, depends on every input bit, so sequential
/// block numbers (all below 2^24 in practice) spread across
/// buckets instead of colliding in one.
#[derive(Clone, Default)]
pub struct AddressHasher {
    state: u64,
}

impl AddressHasher {
    fn mix(&mut self, value: u64) {
        let mut z = value.wrapping_add(0x9E37_79B9_7F4A_7C15);
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        self.state ^= z ^ (z >> 31);
    }
}

impl Hasher for AddressHasher {
    fn finish(&self) -> u64 {
        self.state
    }

    fn write(&mut self, bytes: &[u8]) {
        // Integer keys take the write_u64 path; this covers any
        // other key shape without falling back to byte-at-a-time
        // low-bit behaviour: fold each chunk through the mixer.
        let mut chunks = bytes.chunks_exact(8);
        for chunk in &mut chunks {
            self.mix(u64::from_le_bytes(chunk.try_into().unwrap()));
        }
        let rest = chunks.remainder();
        if !rest.is_empty() {
            let mut tail = [0u8; 8];
            tail[..rest.len()].copy_from_slice(rest);
            self.mix(u64::from_le_bytes(tail));
        }
    }

    fn write_u64(&mut self, value: u64) {
        self.mix(value);
    }

    fn write_usize(&mut self, value: usize) {
        self.mix(value as u64);
    }

    fn write_u32(&mut self, value: u32) {
        self.mix(value as u64);
    }
}

pub type AddressBuildHasher = BuildHasherDefault<AddressHasher>;

/// Outcome of recording one write.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordOutcome {
    /// Repeat of a span still in the recent cache: scan only,
    /// no hash, lookup, or allocation happened.
    RecentHit,
    /// Recorded through the span set (new span, or a repeat
    /// that had aged out of the recent cache; the set insert
    /// is idempotent either way).
    Recorded,
    /// Empty span: nothing written, nothing recorded.
    Empty,
}

/// Per-block coalesced written-span sets with a recent-8 fast
/// path, for texture-over-buffer coherence.
#[derive(Default)]
pub struct WrittenSpanTracker {
    blocks: HashMap<BlockId, Vec<Span>, AddressBuildHasher>,
    recent: [(BlockId, Span); RECENT_SPAN_CAPACITY],
    recent_len: usize,
    recent_next: usize,
    recent_hits: u64,
    slow_records: u64,
}

impl WrittenSpanTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record one written span. A repeat still in the recent
    /// cache takes the fast path; anything else merges into
    /// the block's coalesced set and enters the cache.
    pub fn record_write(&mut self, block: BlockId, span: Span) -> RecordOutcome {
        if span.is_empty() {
            return RecordOutcome::Empty;
        }
        if self.recent[..self.recent_len]
            .iter()
            .any(|&(b, s)| b == block && s == span)
        {
            self.recent_hits += 1;
            return RecordOutcome::RecentHit;
        }
        self.slow_records += 1;
        let set = self.blocks.entry(block).or_default();
        insert_coalesced(set, span);
        self.recent[self.recent_next] = (block, span);
        self.recent_next = (self.recent_next + 1) % RECENT_SPAN_CAPACITY;
        self.recent_len = (self.recent_len + 1).min(RECENT_SPAN_CAPACITY);
        RecordOutcome::Recorded
    }

    /// The block's coalesced written spans, sorted and
    /// non-touching. Empty for an unknown or cleared block.
    pub fn written_spans(&self, block: BlockId) -> &[Span] {
        self.blocks.get(&block).map_or(&[], Vec::as_slice)
    }

    /// Written spans clipped to `range`: the part of a texture
    /// view's byte range that writes have touched.
    pub fn written_within(&self, block: BlockId, range: Span) -> Vec<Span> {
        self.written_spans(block)
            .iter()
            .filter_map(|span| span.intersection(&range))
            .collect()
    }

    pub fn has_writes(&self, block: BlockId) -> bool {
        self.blocks.get(&block).is_some_and(|set| !set.is_empty())
    }

    /// Settle and forget one block (texture destroyed or
    /// coherence done), returning its written spans. Recent
    /// entries for the block drop too, so an identical later
    /// write records instead of hitting a stale fast path.
    pub fn take_block(&mut self, block: BlockId) -> Vec<Span> {
        self.drop_recent(block);
        self.blocks.remove(&block).unwrap_or_default()
    }

    pub fn clear(&mut self) {
        self.blocks.clear();
        self.recent_len = 0;
        self.recent_next = 0;
    }

    fn drop_recent(&mut self, block: BlockId) {
        // Compact survivors to the front; ring order among the
        // survivors does not matter, only membership does.
        let mut kept = 0;
        for i in 0..self.recent_len {
            if self.recent[i].0 != block {
                self.recent[kept] = self.recent[i];
                kept += 1;
            }
        }
        self.recent_len = kept;
        self.recent_next = kept % RECENT_SPAN_CAPACITY;
    }

    /// Writes answered by the recent cache (scan only).
    pub fn recent_hits(&self) -> u64 {
        self.recent_hits
    }

    /// Writes that went through hash + lookup + set insert.
    pub fn slow_records(&self) -> u64 {
        self.slow_records
    }

    pub fn block_count(&self) -> usize {
        self.blocks.len()
    }
}

/// Insert into a sorted, disjoint, non-touching set, merging
/// every span the new one overlaps or meets.
fn insert_coalesced(set: &mut Vec<Span>, span: Span) {
    let first = set.partition_point(|s| s.end < span.start);
    let mut merged = span;
    let mut last = first;
    while last < set.len() && set[last].start <= merged.end {
        merged = merged.union(&set[last]);
        last += 1;
    }
    set.splice(first..last, [merged]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relations() {
        let a = Span::new(0, 64);
        assert_eq!(a.relation(&Span::new(128, 192)), SpanRelation::Before);
        assert_eq!(a.relation(&Span::new(64, 128)), SpanRelation::Meets);
        assert_eq!(a.relation(&Span::new(32, 96)), SpanRelation::Overlaps);
        assert_eq!(Span::new(64, 128).relation(&a), SpanRelation::MetBy);
        assert_eq!(Span::new(128, 192).relation(&a), SpanRelation::After);
        assert!(a.meets(&Span::new(64, 128)));
        assert!(a.is_before(&Span::new(65, 128)));
        assert!(Span::new(65, 128).is_after(&a));
    }

    #[test]
    fn meeting_and_overlapping_spans_coalesce() {
        let mut tracker = WrittenSpanTracker::new();
        tracker.record_write(1, Span::new(64, 128));
        tracker.record_write(1, Span::new(0, 64));
        tracker.record_write(1, Span::new(256, 320));
        tracker.record_write(1, Span::new(100, 300));
        assert_eq!(tracker.written_spans(1), [Span::new(0, 320)]);
    }

    #[test]
    fn repeat_write_hits_recent_cache() {
        let mut tracker = WrittenSpanTracker::new();
        assert_eq!(
            tracker.record_write(7, Span::new(0, 4096)),
            RecordOutcome::Recorded
        );
        for _ in 0..100 {
            assert_eq!(
                tracker.record_write(7, Span::new(0, 4096)),
                RecordOutcome::RecentHit
            );
        }
        assert_eq!(tracker.recent_hits(), 100);
        assert_eq!(tracker.slow_records(), 1);
    }

    #[test]
    fn aged_out_repeat_records_again_idempotently() {
        let mut tracker = WrittenSpanTracker::new();
        tracker.record_write(1, Span::new(0, 64));
        for i in 0..RECENT_SPAN_CAPACITY as u64 {
            tracker.record_write(2 + i, Span::new(0, 64));
        }
        assert_eq!(
            tracker.record_write(1, Span::new(0, 64)),
            RecordOutcome::Recorded
        );
        assert_eq!(tracker.written_spans(1), [Span::new(0, 64)]);
    }

    #[test]
    fn take_block_drops_recent_entries() {
        let mut tracker = WrittenSpanTracker::new();
        tracker.record_write(3, Span::new(0, 64));
        assert_eq!(tracker.take_block(3), [Span::new(0, 64)]);
        assert_eq!(
            tracker.record_write(3, Span::new(0, 64)),
            RecordOutcome::Recorded
        );
        assert_eq!(tracker.written_spans(3), [Span::new(0, 64)]);
    }

    #[test]
    fn low_block_numbers_spread_across_buckets() {
        let mut buckets = [0u32; 1024];
        for block in 0..4096u64 {
            let mut hasher = AddressHasher::default();
            hasher.write_u64(block);
            buckets[(hasher.finish() & 1023) as usize] += 1;
        }
        let occupied = buckets.iter().filter(|&&n| n > 0).count();
        let max_load = *buckets.iter().max().unwrap();
        assert!(occupied > 900, "occupied {occupied}/1024");
        assert!(max_load <= 16, "max load {max_load}");
    }
}
