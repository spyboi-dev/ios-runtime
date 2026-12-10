//! Probe gate for the persistent Vulkan pipeline cache
//! (`verify/pipeline-cache`): the +25% write trigger, atomic
//! replace under a partial temp file, `.bak` fallback on a
//! corrupt main file, bounded quiesce, and the lifetime
//! bytes-written bound. Semantics follow iDroid PR #22
//! (GPL-3.0, oracle only; `docs/reference/idroid.md`).

use metal_compat::pipeline_cache::{
    PersistentPipelineCache, QuiesceOutcome, DEFAULT_QUIESCE_BUDGET,
};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn fresh_dir(tag: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir =
        std::env::temp_dir().join(format!("pipeccache-probe-{}-{tag}-{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn blob(len: usize, fill: u8) -> Vec<u8> {
    // Distinct content per length so a stale blob cannot pass
    // for the current one by length alone.
    (0..len)
        .map(|i| fill.wrapping_add((i % 251) as u8))
        .collect()
}

fn sibling(path: &PathBuf, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

#[test]
fn writes_at_plus_25_percent_not_before() {
    let dir = fresh_dir("trigger");
    let path = dir.join("cache.bin");
    let (mut cache, initial) = PersistentPipelineCache::open(&path);
    assert!(initial.is_empty());

    // First write: any non-empty blob, never an empty one.
    assert!(!cache.maybe_persist(&[]).unwrap());
    assert!(!path.exists());
    assert!(cache.maybe_persist(&blob(100, 1)).unwrap());
    assert_eq!(cache.last_written_len(), 100);
    assert_eq!(cache.load(), blob(100, 1));

    // 100 -> 124 is under +25%: no write. 125 writes.
    assert!(!cache.should_persist(124));
    assert!(!cache.maybe_persist(&blob(124, 2)).unwrap());
    assert_eq!(cache.load(), blob(100, 1));
    assert!(cache.should_persist(125));
    assert!(cache.maybe_persist(&blob(125, 3)).unwrap());
    assert_eq!(cache.last_written_len(), 125);
    assert_eq!(cache.load(), blob(125, 3));

    // Next threshold is ceil(125 * 1.25) = 157.
    assert!(!cache.should_persist(156));
    assert!(!cache.maybe_persist(&blob(156, 4)).unwrap());
    assert!(cache.should_persist(157));
    assert!(cache.maybe_persist(&blob(157, 5)).unwrap());
    assert_eq!(cache.load(), blob(157, 5));
    assert_eq!(cache.writes(), 3);

    // Reopening measures growth from the persisted length.
    let (reopened, loaded) = PersistentPipelineCache::open(&path);
    assert_eq!(loaded, blob(157, 5));
    assert_eq!(reopened.last_written_len(), 157);
    assert!(!reopened.should_persist(196));
    assert!(reopened.should_persist(197));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn partial_tmp_never_replaces_good_blob() {
    let dir = fresh_dir("tmp");
    let path = dir.join("cache.bin");
    let (mut cache, _) = PersistentPipelineCache::open(&path);
    cache.persist(&blob(200, 9)).unwrap();

    // Simulate a write killed mid-temp-file: truncated bytes
    // in the .tmp sibling, main untouched.
    let tmp = sibling(&path, ".tmp");
    fs::write(&tmp, &blob(200, 9)[..40]).unwrap();
    assert_eq!(cache.load(), blob(200, 9));
    let (_, loaded) = PersistentPipelineCache::open(&path);
    assert_eq!(loaded, blob(200, 9));

    // A garbage temp file is likewise inert, and the next
    // real persist still lands.
    fs::write(&tmp, b"not a cache").unwrap();
    assert_eq!(cache.load(), blob(200, 9));
    cache.persist(&blob(300, 10)).unwrap();
    assert_eq!(cache.load(), blob(300, 10));
    assert!(!tmp.exists(), "temp file is consumed by the rename");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn corrupt_main_falls_back_to_bak() {
    let dir = fresh_dir("bak");
    let path = dir.join("cache.bin");
    let (mut cache, _) = PersistentPipelineCache::open(&path);
    cache.persist(&blob(100, 21)).unwrap();
    cache.persist(&blob(200, 22)).unwrap();
    // Previous good blob rotated to .bak.
    assert!(sibling(&path, ".bak").exists());
    assert_eq!(cache.load(), blob(200, 22));

    // Corrupt one payload byte in main: checksum rejects it,
    // load falls back to the .bak blob.
    let mut bytes = fs::read(&path).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 0xff;
    fs::write(&path, &bytes).unwrap();
    assert_eq!(cache.load(), blob(100, 21));

    // Truncated main: same fallback.
    cache.persist(&blob(200, 22)).unwrap();
    let bytes = fs::read(&path).unwrap();
    fs::write(&path, &bytes[..bytes.len() / 2]).unwrap();
    assert_eq!(cache.load(), blob(100, 21));

    // Both corrupt: empty cache, never an error.
    fs::write(sibling(&path, ".bak"), b"junk").unwrap();
    assert!(cache.load().is_empty());
    let (_, loaded) = PersistentPipelineCache::open(&path);
    assert!(loaded.is_empty());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn quiesce_yields_loadable_blob_within_budget() {
    let dir = fresh_dir("quiesce");
    let path = dir.join("cache.bin");
    let (mut cache, _) = PersistentPipelineCache::open(&path);
    cache.persist(&blob(100, 31)).unwrap();

    // 110 is under the +25% trigger; quiesce writes it anyway
    // (the tail a clean stop can still save), inside budget.
    let start = Instant::now();
    let outcome = cache
        .quiesce(&blob(110, 32), DEFAULT_QUIESCE_BUDGET)
        .unwrap();
    let elapsed = start.elapsed();
    assert_eq!(outcome, QuiesceOutcome::Written);
    assert!(
        elapsed < DEFAULT_QUIESCE_BUDGET,
        "quiesce took {elapsed:?}, budget {DEFAULT_QUIESCE_BUDGET:?}"
    );
    assert_eq!(cache.load(), blob(110, 32));
    let (_, loaded) = PersistentPipelineCache::open(&path);
    assert_eq!(loaded, blob(110, 32));

    // Zero budget: nothing is published late; the previous
    // good blob remains the loadable one.
    let outcome = cache.quiesce(&blob(400, 33), Duration::ZERO).unwrap();
    assert_eq!(outcome, QuiesceOutcome::BudgetExceeded);
    assert_eq!(cache.load(), blob(110, 32));
    assert!(!sibling(&path, ".tmp").exists());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn total_bytes_over_growth_within_6x_final() {
    let dir = fresh_dir("bound");
    let path = dir.join("cache.bin");
    let (mut cache, _) = PersistentPipelineCache::open(&path);

    // Grow one byte at a time from 100 to 12800 (doubling
    // seven times over), offering every size to the trigger.
    // Writes land at each +25% threshold, so lifetime bytes
    // written form a geometric series near 5x the final size.
    let final_len = 12_800usize;
    let mut expected_writes = 0u64;
    let mut threshold = 1usize; // first write: any non-empty
    for len in 100..=final_len {
        if len >= threshold {
            expected_writes += 1;
            threshold = (len * 5).div_ceil(4);
        }
        cache.maybe_persist(&blob(len, 41)).unwrap();
    }
    assert_eq!(cache.writes(), expected_writes);
    // The last write lands at the final +25% threshold below
    // `final_len`; under a fifth of the blob stays unwritten
    // once creation goes quiet (the PR #22 property).
    let persisted = cache.last_written_len();
    assert!(persisted < final_len, "persisted {persisted}");
    assert!(
        persisted * 5 >= final_len * 4,
        "persisted {persisted} of {final_len}"
    );
    assert_eq!(cache.load(), blob(persisted, 41));

    let total = cache.total_bytes_written();
    let bound = 6 * final_len as u64;
    assert!(
        total <= bound,
        "total bytes written {total} exceeds 6x final ({bound})"
    );
    // Sanity: the series really is the +25% one, not a single
    // write (which would also pass the bound trivially).
    assert!(cache.writes() >= 20, "writes: {}", cache.writes());
    assert!(total > 4 * final_len as u64, "total: {total}");

    let _ = fs::remove_dir_all(&dir);
}
