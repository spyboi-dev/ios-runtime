//! Probe gate for written-span tracking (`verify/written-spans`):
//! repeat writes take the recent-8 fast path (scan only, no
//! hash/lookup/alloc), the address hasher spreads block numbers
//! below 2^24 across buckets, and per-block span sets keep
//! meets/before-after coalescing semantics for
//! texture-over-buffer coherence. Semantics follow metal2vulkan
//! round 48 (GPL/LGPL, oracle only;
//! `docs/reference/metal2vulkan.md`).

use metal_compat::written_spans::{
    AddressHasher, RecordOutcome, Span, SpanRelation, WrittenSpanTracker, RECENT_SPAN_CAPACITY,
};
use std::hash::Hasher;

#[test]
fn repeat_writes_take_fast_path() {
    let mut tracker = WrittenSpanTracker::new();
    // Two-write command shape: same two spans every frame.
    for _ in 0..1_000 {
        tracker.record_write(11, Span::new(0, 65_536));
        tracker.record_write(11, Span::new(131_072, 196_608));
    }
    println!(
        "fast-path gate: slow_records={} recent_hits={} of 2000 writes",
        tracker.slow_records(),
        tracker.recent_hits()
    );
    assert_eq!(tracker.slow_records(), 2);
    assert_eq!(tracker.recent_hits(), 1_998);
    assert_eq!(
        tracker.written_spans(11),
        [Span::new(0, 65_536), Span::new(131_072, 196_608)]
    );
}

#[test]
fn recent_cache_holds_exactly_eight() {
    let mut tracker = WrittenSpanTracker::new();
    for block in 0..RECENT_SPAN_CAPACITY as u64 {
        tracker.record_write(block, Span::new(0, 64));
    }
    // All eight still resident.
    for block in 0..RECENT_SPAN_CAPACITY as u64 {
        assert_eq!(
            tracker.record_write(block, Span::new(0, 64)),
            RecordOutcome::RecentHit
        );
    }
    // One new write evicts the oldest; its repeat goes slow
    // again but the set insert stays idempotent.
    tracker.record_write(99, Span::new(0, 64));
    assert_eq!(
        tracker.record_write(0, Span::new(0, 64)),
        RecordOutcome::Recorded
    );
    assert_eq!(tracker.written_spans(0), [Span::new(0, 64)]);
    println!(
        "recent-8 gate: capacity={RECENT_SPAN_CAPACITY} slow_records={} recent_hits={}",
        tracker.slow_records(),
        tracker.recent_hits()
    );
}

#[test]
fn bucket_spread_below_2_pow_24() {
    // Sequential block numbers, all far below 2^24: the case a
    // byte-wise hash collapses into one bucket.
    let mut buckets = [0u32; 1024];
    for block in 0..65_536u64 {
        let mut hasher = AddressHasher::default();
        hasher.write_u64(block);
        buckets[(hasher.finish() & 1023) as usize] += 1;
    }
    let occupied = buckets.iter().filter(|&&n| n > 0).count();
    let max_load = *buckets.iter().max().unwrap();
    let min_load = *buckets.iter().min().unwrap();
    println!(
        "bucket gate: 65536 blocks <2^24 into 1024 buckets, occupied={occupied} min={min_load} max={max_load} mean=64"
    );
    assert_eq!(occupied, 1024);
    assert!(max_load <= 96, "max load {max_load}");
    assert!(min_load >= 32, "min load {min_load}");
}

#[test]
fn span_set_meets_before_after() {
    let a = Span::new(0, 64);
    assert!(a.is_before(&Span::new(128, 192)));
    assert!(a.meets(&Span::new(64, 128)));
    assert!(Span::new(128, 192).is_after(&a));
    assert_eq!(a.relation(&Span::new(64, 128)), SpanRelation::Meets);
    assert_eq!(Span::new(64, 128).relation(&a), SpanRelation::MetBy);

    let mut tracker = WrittenSpanTracker::new();
    // Out-of-order writes: disjoint, then meeting, then a
    // bridge overlapping both sides.
    tracker.record_write(5, Span::new(256, 320));
    tracker.record_write(5, Span::new(0, 64));
    tracker.record_write(5, Span::new(64, 128));
    assert_eq!(
        tracker.written_spans(5),
        [Span::new(0, 128), Span::new(256, 320)],
        "meeting spans coalesce, gapped spans stay apart"
    );
    tracker.record_write(5, Span::new(96, 288));
    assert_eq!(tracker.written_spans(5), [Span::new(0, 320)]);
    // Other blocks are independent sets.
    tracker.record_write(6, Span::new(0, 64));
    assert_eq!(tracker.written_spans(6), [Span::new(0, 64)]);
    assert_eq!(tracker.block_count(), 2);
    println!("span-set gate: meets coalesce, before/after gaps hold, bridge merges to 0..320");
}

#[test]
fn texture_view_clipping_and_settle() {
    let mut tracker = WrittenSpanTracker::new();
    tracker.record_write(9, Span::new(1_024, 8_192));
    tracker.record_write(9, Span::new(16_384, 20_480));
    // A texture view over bytes 4096..18432 sees only the
    // written parts inside it, clipped to the view.
    assert_eq!(
        tracker.written_within(9, Span::new(4_096, 18_432)),
        [Span::new(4_096, 8_192), Span::new(16_384, 18_432)]
    );
    assert!(tracker.has_writes(9));
    // Settling returns the spans and drops recent entries: the
    // same write afterwards records afresh, not a stale hit.
    assert_eq!(
        tracker.take_block(9),
        [Span::new(1_024, 8_192), Span::new(16_384, 20_480)]
    );
    assert!(!tracker.has_writes(9));
    assert_eq!(
        tracker.record_write(9, Span::new(1_024, 8_192)),
        RecordOutcome::Recorded
    );
    // Empty writes record nothing.
    assert_eq!(
        tracker.record_write(9, Span::new(512, 512)),
        RecordOutcome::Empty
    );
    println!("view gate: clipped 4096..8192 + 16384..18432, settle drops recent, empty is a no-op");
}
