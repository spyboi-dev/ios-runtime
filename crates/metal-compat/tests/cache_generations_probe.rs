//! Probe gate for generation-keyed pipeline caches
//! (`verify/cache-generations`): a blob written by one
//! driver generation is never offered to another, stale
//! generations are pruned keeping current plus previous,
//! inspect flags bad entries without loading payloads, and
//! the keyed path keeps the growth/atomic/quiesce behavior
//! of the legacy path. Cache discipline follows the hakios
//! Arcturus `arcturus-helper` oracle notes
//! (`docs/reference/hakios-metal.md`, round 13).

use metal_compat::pipeline_cache::{
    inspect_generations, keyed_cache_path, prune_stale_generations, DriverFingerprint,
    EntryValidity, PersistentPipelineCache, QuiesceOutcome, DEFAULT_QUIESCE_BUDGET,
    LEGACY_GENERATION_KEY,
};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn fresh_dir(tag: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("cachegen-probe-{}-{tag}-{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn blob(len: usize, fill: u8) -> Vec<u8> {
    (0..len)
        .map(|i| fill.wrapping_add((i % 251) as u8))
        .collect()
}

fn sibling(path: &PathBuf, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// Distinct generations: same device, driver version and
/// UUID move together (a system-driver vs Turnip switch
/// changes both).
fn generation(n: u8) -> DriverFingerprint {
    DriverFingerprint::new([n; 16], 0x5143, 0x4301, 0x1000 + u32::from(n))
}

fn write_generation(base: &PathBuf, fp: &DriverFingerprint, fill: u8) {
    let (mut cache, _) = PersistentPipelineCache::open_keyed(base, fp);
    cache.persist(&blob(120, fill)).unwrap();
    // Distinct mtimes make the pruning recency order
    // unambiguous on coarse-timestamp filesystems.
    std::thread::sleep(Duration::from_millis(15));
}

#[test]
fn generation_a_blob_is_never_loaded_for_generation_b() {
    let dir = fresh_dir("isolation");
    let base = dir.join("pipeline-cache.bin");
    let gen_a = generation(1);
    let gen_b = generation(2);

    // Generation A writes its blob.
    let (mut cache_a, initial_a) = PersistentPipelineCache::open_keyed(&base, &gen_a);
    assert!(initial_a.is_empty());
    assert_eq!(cache_a.generation_key(), Some(gen_a.key()));
    assert_eq!(cache_a.path(), keyed_cache_path(&base, &gen_a).as_path());
    cache_a.persist(&blob(200, 11)).unwrap();
    assert!(keyed_cache_path(&base, &gen_a).exists());

    // Generation B opens empty: A's blob is not offered.
    let (mut cache_b, initial_b) = PersistentPipelineCache::open_keyed(&base, &gen_b);
    assert!(
        initial_b.is_empty(),
        "generation B must not load generation A's blob"
    );
    assert_eq!(cache_b.last_written_len(), 0);
    cache_b.persist(&blob(200, 22)).unwrap();

    // Each generation reloads exactly its own blob.
    let (_, loaded_a) = PersistentPipelineCache::open_keyed(&base, &gen_a);
    assert_eq!(loaded_a, blob(200, 11));
    let (_, loaded_b) = PersistentPipelineCache::open_keyed(&base, &gen_b);
    assert_eq!(loaded_b, blob(200, 22));

    // A legacy unkeyed blob at the base path is likewise
    // never offered to a keyed open (unknown generation),
    // while the legacy path still loads it unchanged.
    let (mut legacy, _) = PersistentPipelineCache::open(&base);
    legacy.persist(&blob(200, 33)).unwrap();
    let gen_c = generation(3);
    let (_, loaded_c) = PersistentPipelineCache::open_keyed(&base, &gen_c);
    assert!(loaded_c.is_empty());
    let (_, loaded_legacy) = PersistentPipelineCache::open(&base);
    assert_eq!(loaded_legacy, blob(200, 33));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn pruning_keeps_current_and_previous_removes_older() {
    let dir = fresh_dir("prune");
    let base = dir.join("pipeline-cache.bin");
    let (a, b, c, d) = (generation(1), generation(2), generation(3), generation(4));
    let path_of = |fp: &DriverFingerprint| keyed_cache_path(&base, fp);

    write_generation(&base, &a, 1);
    // B gets a .bak too (second persist rotates the first).
    write_generation(&base, &b, 2);
    let (mut cache_b, _) = PersistentPipelineCache::open_keyed(&base, &b);
    cache_b.persist(&blob(240, 2)).unwrap();
    assert!(sibling(&path_of(&b), ".bak").exists());
    std::thread::sleep(Duration::from_millis(15));

    // Opening C prunes: C (current) + B (previous) stay,
    // A goes. The explicit report agrees.
    let (mut cache_c, _) = PersistentPipelineCache::open_keyed(&base, &c);
    assert!(!path_of(&a).exists(), "oldest generation pruned");
    assert!(path_of(&b).exists(), "previous generation kept");
    assert!(sibling(&path_of(&b), ".bak").exists(), "previous .bak kept");
    let report = prune_stale_generations(&base, &c.key());
    assert!(report.removed_keys.is_empty(), "already pruned: {report:?}");
    assert!(report.kept_keys.contains(&b.key()));
    // C writes its blob, becoming the newest generation.
    cache_c.persist(&blob(120, 3)).unwrap();
    drop(cache_c);
    std::thread::sleep(Duration::from_millis(15));

    // Opening and writing under D prunes B (now older than
    // previous C), keeping D's own main + .bak and C.
    let (mut cache_d, _) = PersistentPipelineCache::open_keyed(&base, &d);
    cache_d.persist(&blob(120, 4)).unwrap();
    cache_d.persist(&blob(240, 4)).unwrap();
    assert!(!path_of(&b).exists(), "B pruned once D is current");
    assert!(!sibling(&path_of(&b), ".bak").exists());
    assert!(path_of(&c).exists(), "previous generation C kept");
    assert!(path_of(&d).exists(), "current main never pruned");
    assert!(
        sibling(&path_of(&d), ".bak").exists(),
        "current .bak never pruned"
    );

    // Inspect sees exactly the kept generations.
    let infos = inspect_generations(&base);
    let keys: Vec<&str> = infos.iter().map(|i| i.key.as_str()).collect();
    assert_eq!(
        keys,
        vec![c.key().as_str(), d.key().as_str()],
        "inspect after prune: {keys:?}"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn inspect_flags_bad_entries_and_reports_sizes() {
    let dir = fresh_dir("inspect");
    let base = dir.join("pipeline-cache.bin");
    let good = generation(1);
    let bad_magic = generation(2);
    let truncated = generation(3);
    let checksum = generation(4);

    // Write generation files directly (legacy open on the
    // keyed path) so open-time pruning does not remove the
    // fixtures before inspect runs.
    let write_file = |fp: &DriverFingerprint, fill: u8| {
        let (mut cache, _) = PersistentPipelineCache::open(keyed_cache_path(&base, fp));
        cache.persist(&blob(120, fill)).unwrap();
    };
    write_file(&good, 5);
    // Bad magic: garbage where a generation file belongs.
    fs::write(keyed_cache_path(&base, &bad_magic), b"not a pipeline cache").unwrap();
    // Truncated: a valid file cut short.
    write_file(&truncated, 6);
    let trunc_path = keyed_cache_path(&base, &truncated);
    let bytes = fs::read(&trunc_path).unwrap();
    fs::write(&trunc_path, &bytes[..bytes.len() / 2]).unwrap();
    // Checksum fail: valid header, flipped payload byte.
    write_file(&checksum, 7);
    let sum_path = keyed_cache_path(&base, &checksum);
    let mut bytes = fs::read(&sum_path).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 0xff;
    fs::write(&sum_path, &bytes).unwrap();

    let before: Vec<_> = fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name())
        .collect();
    let infos = inspect_generations(&base);
    let after: Vec<_> = fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name())
        .collect();
    assert_eq!(before.len(), after.len(), "inspect creates nothing");

    let by_key = |fp: &DriverFingerprint| {
        infos
            .iter()
            .find(|i| i.key == fp.key())
            .unwrap_or_else(|| panic!("generation {} missing from {infos:?}", fp.key()))
    };

    let good_info = by_key(&good);
    assert_eq!(good_info.validity(), EntryValidity::Ok);
    assert!(good_info.is_loadable());
    assert_eq!(good_info.fingerprint, Some(good));
    // 120-byte payload + 24-byte header.
    assert_eq!(good_info.total_bytes, 144);
    assert_eq!(good_info.main.unwrap().bytes, 144);

    let magic_info = by_key(&bad_magic);
    assert_eq!(magic_info.validity(), EntryValidity::BadMagic);
    assert_eq!(magic_info.validity().name(), "bad-magic");
    assert!(!magic_info.is_loadable());
    assert_eq!(magic_info.total_bytes, 20);

    assert_eq!(by_key(&truncated).validity(), EntryValidity::Truncated);
    assert_eq!(by_key(&checksum).validity(), EntryValidity::ChecksumFail);

    // The legacy file appears under its pseudo-key once it
    // exists, and inspect still flags a corrupt one.
    fs::write(&base, b"junkjunkjunk").unwrap();
    let infos = inspect_generations(&base);
    let legacy = infos
        .iter()
        .find(|i| i.key == LEGACY_GENERATION_KEY)
        .expect("legacy entry reported");
    assert_eq!(legacy.validity(), EntryValidity::BadMagic);
    assert_eq!(legacy.fingerprint, None);
    assert_eq!(legacy.total_bytes, 12);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn keyed_path_keeps_growth_atomic_and_quiesce_behavior() {
    let dir = fresh_dir("behavior");
    let base = dir.join("pipeline-cache.bin");
    let fp = generation(9);
    let (mut cache, initial) = PersistentPipelineCache::open_keyed(&base, &fp);
    assert!(initial.is_empty());

    // +25% trigger, same thresholds as the legacy path.
    assert!(!cache.maybe_persist(&[]).unwrap());
    assert!(cache.maybe_persist(&blob(100, 1)).unwrap());
    assert!(!cache.should_persist(124));
    assert!(!cache.maybe_persist(&blob(124, 2)).unwrap());
    assert_eq!(cache.load(), blob(100, 1));
    assert!(cache.maybe_persist(&blob(125, 3)).unwrap());
    assert_eq!(cache.load(), blob(125, 3));

    // Partial .tmp never replaces the good blob.
    let tmp = sibling(&cache.path().to_path_buf(), ".tmp");
    fs::write(&tmp, b"partial").unwrap();
    assert_eq!(cache.load(), blob(125, 3));

    // Corrupt main falls back to this generation's .bak.
    cache.persist(&blob(200, 4)).unwrap();
    let mut bytes = fs::read(cache.path()).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 0xff;
    fs::write(cache.path(), &bytes).unwrap();
    assert_eq!(cache.load(), blob(125, 3));

    // Quiesce writes the under-threshold tail inside budget;
    // a zero budget publishes nothing late.
    cache.persist(&blob(200, 4)).unwrap();
    let outcome = cache
        .quiesce(&blob(210, 5), DEFAULT_QUIESCE_BUDGET)
        .unwrap();
    assert_eq!(outcome, QuiesceOutcome::Written);
    assert_eq!(cache.load(), blob(210, 5));
    let outcome = cache.quiesce(&blob(400, 6), Duration::ZERO).unwrap();
    assert_eq!(outcome, QuiesceOutcome::BudgetExceeded);
    assert_eq!(cache.load(), blob(210, 5));
    assert!(!tmp.exists());

    // Reopening the same generation resumes from its blob.
    let (reopened, loaded) = PersistentPipelineCache::open_keyed(&base, &fp);
    assert_eq!(loaded, blob(210, 5));
    assert_eq!(reopened.last_written_len(), 210);

    let _ = fs::remove_dir_all(&dir);
}
