//! Persistent Vulkan pipeline cache: growth-triggered atomic
//! writes of the `vkGetPipelineCacheData` blob so compiled
//! pipelines survive process death (SIGKILL included) instead
//! of being recompiled on every launch.
//!
//! Shape (iDroid PR #22 semantics, GPL-3.0 oracle only; see
//! `docs/reference/idroid.md` round-5 notes):
//!
//! - Write when the blob has grown by at least 25% since the
//!   last write (first write on any non-empty blob). Lifetime
//!   bytes written stay near 5x the final size, and under a
//!   fifth of the blob is unwritten once creation goes quiet.
//!   Writing only at size-doubling, the earlier shape, lost up
//!   to half of each boot's compilations to SIGKILL.
//! - Atomic replace: write `*.tmp`, fsync, rotate the previous
//!   good blob to `*.bak`, rename over the main file, fsync
//!   the directory. A write cut by a deadline or a kill leaves
//!   either the new blob or the previous one loadable, never a
//!   torn file.
//! - A small header (magic, payload length, checksum) makes
//!   truncation and corruption detectable. Loading tries the
//!   main file, then `*.bak`, then starts empty: a bad cache
//!   costs a recompile, never a failed launch.
//! - `quiesce` performs the final write on app stop, bounded
//!   by a budget (default 2.5 s, inside the 3 s grace Android
//!   gives a stopping process). The deadline is checked before
//!   the rename, so an over-budget quiesce keeps the previous
//!   good blob instead of publishing a late one.
//! - Idle checkpoint (OneiOS be6949f semantics, MIT oracle
//!   only; see `docs/reference/oneios.md` round-24 notes):
//!   growth under the +25% trigger is tracked as unwritten
//!   growth stamped at the addition event's own time, and a
//!   poll (`checkpoint_if_idle_at`) writes it once the cache
//!   has been quiet for a delay that scales with blob size
//!   ([`idle_checkpoint_delay_ms`]: 2 s base, +1 ms per KiB,
//!   capped at 30 s). The shared device never drops, so
//!   without this the sub-threshold tail would wait for
//!   another pipeline or a clean stop and die with a kill.
//!   The checkpoint reuses the atomic write path, writes the
//!   current generation's file for keyed caches, and on
//!   failure keeps the growth pending with the next attempt
//!   one delay out. The +25% writes and `quiesce` are
//!   unchanged. Quiet time runs from the event's timestamp,
//!   never from when a later pass observes it (the round-8
//!   discipline in `docs/reference/metal2vulkan.md`, as the
//!   staging pool's `give_back_idle_at` already follows).
//!
//! Generation keying (hakios Arcturus `arcturus-helper`
//! cache discipline, oracle only; see
//! `docs/reference/hakios-metal.md` round-13 notes):
//!
//! - A blob is only valid for the driver that wrote it. The
//!   Turnip fallback can switch the active driver between
//!   boots, so keyed caches live in per-driver files
//!   (`pipeline-cache-<key>.bin`, key from
//!   [`DriverFingerprint`]: pipeline-cache UUID, vendor and
//!   device IDs, driver version) and opening one generation
//!   never offers another generation's blob as initial data.
//! - After a keyed open or successful write, stale
//!   generations are pruned: the current generation plus the
//!   most recently written previous one stay, older files
//!   (main, `.bak`, `.tmp`) go. Pruning never removes the
//!   current generation and never fails the open or write.
//! - [`inspect_generations`] reports per-generation sizes
//!   and entry validity (ok / bad-magic / truncated /
//!   checksum-fail) without loading payloads into a cache.
//! - The unkeyed [`PersistentPipelineCache::open`] path is
//!   the legacy behavior: it loads exactly the file it is
//!   given, whatever driver wrote it. Keyed opens never read
//!   the legacy file (its generation is unknown, so offering
//!   it would break the keying guarantee) and pruning never
//!   deletes it; callers that can supply a fingerprint use
//!   [`PersistentPipelineCache::open_keyed`].
//!
//! This module is arch-independent and has no dependencies:
//! the Vulkan side (`vulkan.rs`) owns the `vk::PipelineCache`
//! handle and hands blobs in and out.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

/// Default budget for the final write on app stop.
pub const DEFAULT_QUIESCE_BUDGET: Duration = Duration::from_millis(2500);

/// Growth numerator/denominator for the write trigger:
/// persist when `current >= ceil(last * 5 / 4)`.
const GROWTH_NUM: u64 = 5;
const GROWTH_DEN: u64 = 4;

/// Idle-checkpoint delay floor: even a tiny blob waits this
/// long after its last addition, so a burst of pipeline
/// creations coalesces into one write.
pub const IDLE_CHECKPOINT_BASE_MS: u64 = 2_000;
/// Idle-checkpoint delay ceiling: the longest sub-threshold
/// growth can sit unwritten while the process lives.
pub const IDLE_CHECKPOINT_MAX_MS: u64 = 30_000;
/// Blob bytes per extra millisecond of idle delay. A larger
/// blob costs more to write (encode, fsync, rename), so it
/// waits longer for more growth to coalesce.
pub const IDLE_CHECKPOINT_BYTES_PER_MS: u64 = 1024;

/// How long the cache must stay quiet after the last
/// pipeline addition before sub-threshold growth is
/// checkpointed, as a function of the full blob size:
/// `clamp(2000 + blob_len / 1024, 2000, 30000)` milliseconds
/// (2 s base, +1 ms per KiB, 30 s cap). Monotonic
/// non-decreasing in `blob_len` and bounded at both ends.
pub fn idle_checkpoint_delay_ms(blob_len: usize) -> u64 {
    (IDLE_CHECKPOINT_BASE_MS + blob_len as u64 / IDLE_CHECKPOINT_BYTES_PER_MS)
        .min(IDLE_CHECKPOINT_MAX_MS)
}

const MAGIC: &[u8; 8] = b"IOSPCACH";
/// magic (8) + payload length u64 LE (8) + checksum u64 LE (8).
const HEADER_LEN: usize = 24;

fn checksum(payload: &[u8]) -> u64 {
    // FNV-1a 64 over the payload, seeded with the length so a
    // truncated-then-padded file cannot collide by prefix.
    let mut hash: u64 =
        0xcbf2_9ce4_8422_2325 ^ (payload.len() as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    for &byte in payload {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn encode(payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER_LEN + payload.len());
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&(payload.len() as u64).to_le_bytes());
    out.extend_from_slice(&checksum(payload).to_le_bytes());
    out.extend_from_slice(payload);
    out
}

/// Validity of one cache file, as [`inspect_generations`]
/// reports it. Classification order: bad magic (when at
/// least the 8 magic bytes are present), then truncation
/// (short header, or a file length disagreeing with the
/// header's payload length in either direction), then
/// checksum failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryValidity {
    Ok,
    BadMagic,
    Truncated,
    ChecksumFail,
}

impl EntryValidity {
    /// Stable spelling for logs and inspect output.
    pub fn name(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::BadMagic => "bad-magic",
            Self::Truncated => "truncated",
            Self::ChecksumFail => "checksum-fail",
        }
    }
}

fn classify_bytes(bytes: &[u8]) -> EntryValidity {
    if bytes.len() >= MAGIC.len() && &bytes[0..8] != MAGIC {
        return EntryValidity::BadMagic;
    }
    if bytes.len() < HEADER_LEN {
        return EntryValidity::Truncated;
    }
    let len = u64::from_le_bytes(bytes[8..16].try_into().unwrap()) as usize;
    let want = u64::from_le_bytes(bytes[16..24].try_into().unwrap());
    if bytes.len() != HEADER_LEN + len {
        return EntryValidity::Truncated;
    }
    if checksum(&bytes[HEADER_LEN..]) != want {
        return EntryValidity::ChecksumFail;
    }
    EntryValidity::Ok
}

/// Decode one cache file's bytes. Returns `None` on any
/// mismatch: bad magic, length disagreement (truncation or
/// trailing bytes), or checksum failure.
fn decode(bytes: &[u8]) -> Option<Vec<u8>> {
    if classify_bytes(bytes) != EntryValidity::Ok {
        return None;
    }
    Some(bytes[HEADER_LEN..].to_vec())
}

/// Classify one cache file on disk, streaming the payload
/// through the checksum so inspect never holds a whole blob
/// in memory. `None` when the file cannot be opened or its
/// metadata cannot be read.
fn classify_file(path: &Path) -> Option<(u64, EntryValidity)> {
    let mut file = File::open(path).ok()?;
    let total = file.metadata().ok()?.len();
    let mut header = [0u8; HEADER_LEN];
    let header_len = (total.min(HEADER_LEN as u64)) as usize;
    file.read_exact(&mut header[..header_len]).ok()?;
    if header_len >= MAGIC.len() && &header[0..8] != MAGIC {
        return Some((total, EntryValidity::BadMagic));
    }
    if total < HEADER_LEN as u64 {
        return Some((total, EntryValidity::Truncated));
    }
    let payload_len = u64::from_le_bytes(header[8..16].try_into().unwrap());
    let want = u64::from_le_bytes(header[16..24].try_into().unwrap());
    if total != HEADER_LEN as u64 + payload_len {
        return Some((total, EntryValidity::Truncated));
    }
    // Same FNV-1a as `checksum`, fed in chunks.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325 ^ payload_len.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    let mut remaining = payload_len;
    let mut buf = [0u8; 8192];
    while remaining > 0 {
        let want_read = remaining.min(buf.len() as u64) as usize;
        match file.read(&mut buf[..want_read]) {
            Ok(0) => return Some((total, EntryValidity::Truncated)),
            Ok(n) => {
                for &byte in &buf[..n] {
                    hash ^= u64::from(byte);
                    hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
                }
                remaining -= n as u64;
            }
            Err(_) => return Some((total, EntryValidity::Truncated)),
        }
    }
    if hash != want {
        return Some((total, EntryValidity::ChecksumFail));
    }
    Some((total, EntryValidity::Ok))
}

fn read_valid(path: &Path) -> Option<Vec<u8>> {
    let bytes = fs::read(path).ok()?;
    decode(&bytes)
}

fn sibling_with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

#[cfg(unix)]
fn fsync_dir(path: &Path) {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            if let Ok(dir) = File::open(parent) {
                let _ = dir.sync_all();
            }
        }
    }
}

#[cfg(not(unix))]
fn fsync_dir(_path: &Path) {}

/// Identity of the driver generation a pipeline-cache blob
/// belongs to: the fields of `VkPhysicalDeviceProperties`
/// that determine whether a blob can be reused
/// (`pipelineCacheUUID`, `vendorID`, `deviceID`,
/// `driverVersion`). The Vulkan side fills this from the
/// queried properties; this module stays driver-agnostic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DriverFingerprint {
    pub pipeline_cache_uuid: [u8; 16],
    pub vendor_id: u32,
    pub device_id: u32,
    pub driver_version: u32,
}

impl DriverFingerprint {
    pub fn new(
        pipeline_cache_uuid: [u8; 16],
        vendor_id: u32,
        device_id: u32,
        driver_version: u32,
    ) -> Self {
        Self {
            pipeline_cache_uuid,
            vendor_id,
            device_id,
            driver_version,
        }
    }

    /// Stable filename-safe key for this generation, e.g.
    /// `v5143-d4301-r00012345-00112233...` (vendor, device,
    /// driver version in hex, then the UUID as 32 hex
    /// digits). Same fields, same key, across processes and
    /// boots; any field change is a new generation.
    pub fn key(&self) -> String {
        let mut uuid_hex = String::with_capacity(32);
        for byte in self.pipeline_cache_uuid {
            uuid_hex.push_str(&format!("{byte:02x}"));
        }
        format!(
            "v{:04x}-d{:04x}-r{:08x}-{}",
            self.vendor_id, self.device_id, self.driver_version, uuid_hex
        )
    }

    /// Parse a key produced by [`DriverFingerprint::key`].
    /// `None` for anything else (including the `legacy`
    /// pseudo-key [`inspect_generations`] reports).
    pub fn parse_key(key: &str) -> Option<Self> {
        let mut parts = key.split('-');
        let vendor_id = u32::from_str_radix(parts.next()?.strip_prefix('v')?, 16).ok()?;
        let device_id = u32::from_str_radix(parts.next()?.strip_prefix('d')?, 16).ok()?;
        let driver_version = u32::from_str_radix(parts.next()?.strip_prefix('r')?, 16).ok()?;
        let uuid_hex = parts.next()?;
        if parts.next().is_some() || uuid_hex.len() != 32 {
            return None;
        }
        let mut pipeline_cache_uuid = [0u8; 16];
        for (i, byte) in pipeline_cache_uuid.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&uuid_hex[i * 2..i * 2 + 2], 16).ok()?;
        }
        Some(Self {
            pipeline_cache_uuid,
            vendor_id,
            device_id,
            driver_version,
        })
    }
}

/// Split a base cache path into the pieces generation file
/// names are built from: directory, `<stem>-` prefix, and
/// extension (including the dot, empty when the base has
/// none). `pipeline-cache.bin` yields prefix
/// `pipeline-cache-` and extension `.bin`.
fn base_parts(base: &Path) -> (PathBuf, String, String) {
    let dir = base.parent().map(Path::to_path_buf).unwrap_or_default();
    let name = base
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "pipeline-cache.bin".to_string());
    let (stem, ext) = match name.rfind('.') {
        Some(dot) if dot > 0 => (name[..dot].to_string(), name[dot..].to_string()),
        _ => (name, String::new()),
    };
    (dir, format!("{stem}-"), ext)
}

/// The cache file for generation `key` under base path
/// `base`: `<stem>-<key><ext>` beside the base file, e.g.
/// `pipeline-cache-v5143-d4301-r00012345-....bin`. The
/// existing `.bak`/`.tmp` discipline applies to the keyed
/// name unchanged.
pub fn generation_path(base: &Path, key: &str) -> PathBuf {
    let (dir, prefix, ext) = base_parts(base);
    dir.join(format!("{prefix}{key}{ext}"))
}

/// The cache file for `fingerprint` under base path `base`.
pub fn keyed_cache_path(base: &Path, fingerprint: &DriverFingerprint) -> PathBuf {
    generation_path(base, &fingerprint.key())
}

/// The keyed cache file for `fingerprint` at the default
/// location (see [`default_cache_path`]).
pub fn default_keyed_cache_path(fingerprint: &DriverFingerprint) -> PathBuf {
    keyed_cache_path(&default_cache_path(), fingerprint)
}

/// Key reported for the unkeyed legacy file.
pub const LEGACY_GENERATION_KEY: &str = "legacy";

/// Files belonging to one generation on disk.
#[derive(Debug, Default)]
struct GenerationFiles {
    main: Option<PathBuf>,
    bak: Option<PathBuf>,
    tmp: Option<PathBuf>,
}

impl GenerationFiles {
    fn paths(&self) -> impl Iterator<Item = &PathBuf> {
        [&self.main, &self.bak, &self.tmp].into_iter().flatten()
    }

    /// Most recent modification time across the generation's
    /// files: the "last used" proxy pruning ranks by (a
    /// generation is written when its driver runs).
    fn last_modified(&self) -> Option<SystemTime> {
        self.paths()
            .filter_map(|p| fs::metadata(p).ok()?.modified().ok())
            .max()
    }
}

/// Scan the base path's directory for generation files.
/// Files that do not match `<stem>-<key><ext>[.bak|.tmp]`
/// are ignored; a missing or unreadable directory yields
/// no generations.
fn discover_generations(base: &Path) -> BTreeMap<String, GenerationFiles> {
    let (dir, prefix, ext) = base_parts(base);
    let scan_dir = if dir.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        dir.clone()
    };
    let mut generations: BTreeMap<String, GenerationFiles> = BTreeMap::new();
    let entries = match fs::read_dir(&scan_dir) {
        Ok(entries) => entries,
        Err(_) => return generations,
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(rest) = name.strip_prefix(&prefix) else {
            continue;
        };
        let (key, slot) = if let Some(k) = rest.strip_suffix(&format!("{ext}.bak")) {
            (k, 1)
        } else if let Some(k) = rest.strip_suffix(&format!("{ext}.tmp")) {
            (k, 2)
        } else if let Some(k) = rest.strip_suffix(&ext) {
            (k, 0)
        } else {
            continue;
        };
        if key.is_empty() || key.contains('/') {
            continue;
        }
        // With an extensionless base, `strip_suffix("")`
        // matches any name; a dotted remainder is a foreign
        // file (e.g. `cache-notes.txt`), not a generation.
        if ext.is_empty() && key.contains('.') {
            continue;
        }
        let files = generations.entry(key.to_string()).or_default();
        match slot {
            0 => files.main = Some(entry.path()),
            1 => files.bak = Some(entry.path()),
            _ => files.tmp = Some(entry.path()),
        }
    }
    generations
}

/// Size and validity of one cache file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CacheFileInfo {
    pub bytes: u64,
    pub validity: EntryValidity,
}

/// Inspect report for one cache generation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GenerationInfo {
    /// Generation key, or [`LEGACY_GENERATION_KEY`] for the
    /// unkeyed legacy file.
    pub key: String,
    /// The fingerprint parsed from `key`; `None` for the
    /// legacy file and unparseable keys.
    pub fingerprint: Option<DriverFingerprint>,
    /// Total bytes of the generation's files (main + `.bak`
    /// + `.tmp`).
    pub total_bytes: u64,
    pub main: Option<CacheFileInfo>,
    pub bak: Option<CacheFileInfo>,
    /// Newest modification time across the generation's
    /// files.
    pub last_modified: Option<SystemTime>,
}

impl GenerationInfo {
    /// Headline validity: the main file's when present,
    /// else the `.bak`'s, else `Truncated` (a generation
    /// holding only a partial `.tmp`).
    pub fn validity(&self) -> EntryValidity {
        self.main
            .or(self.bak)
            .map(|f| f.validity)
            .unwrap_or(EntryValidity::Truncated)
    }

    /// Whether opening this generation would load a blob:
    /// main or `.bak` validates.
    pub fn is_loadable(&self) -> bool {
        [self.main, self.bak]
            .into_iter()
            .flatten()
            .any(|f| f.validity == EntryValidity::Ok)
    }
}

fn file_info(path: &Option<PathBuf>) -> Option<CacheFileInfo> {
    let path = path.as_ref()?;
    let (bytes, validity) = classify_file(path)?;
    Some(CacheFileInfo { bytes, validity })
}

/// Report every cache generation under base path `base`:
/// per-generation key, total bytes, and main/`.bak`
/// validity, plus the legacy unkeyed file when present.
/// Payloads are streamed through the checksum, never loaded
/// into a cache and never returned. Sorted by key, legacy
/// last. A missing directory reports no generations.
pub fn inspect_generations(base: &Path) -> Vec<GenerationInfo> {
    let mut infos = Vec::new();
    for (key, files) in discover_generations(base) {
        let total_bytes = files
            .paths()
            .filter_map(|p| fs::metadata(p).ok())
            .map(|m| m.len())
            .sum();
        infos.push(GenerationInfo {
            fingerprint: DriverFingerprint::parse_key(&key),
            key,
            total_bytes,
            main: file_info(&files.main),
            bak: file_info(&files.bak),
            last_modified: files.last_modified(),
        });
    }
    // The legacy unkeyed file is reported (so a stale blob
    // from before keying is visible) but is never a pruning
    // candidate.
    let legacy = GenerationFiles {
        main: base.is_file().then(|| base.to_path_buf()),
        bak: {
            let bak = sibling_with_suffix(base, ".bak");
            bak.is_file().then_some(bak)
        },
        tmp: None,
    };
    if legacy.main.is_some() || legacy.bak.is_some() {
        let total_bytes = legacy
            .paths()
            .filter_map(|p| fs::metadata(p).ok())
            .map(|m| m.len())
            .sum();
        infos.push(GenerationInfo {
            key: LEGACY_GENERATION_KEY.to_string(),
            fingerprint: None,
            total_bytes,
            main: file_info(&legacy.main),
            bak: file_info(&legacy.bak),
            last_modified: legacy.last_modified(),
        });
    }
    infos
}

/// Outcome of a pruning pass. Pruning is best-effort:
/// `failures` counts files that could not be removed and
/// were left in place.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PruneReport {
    pub kept_keys: Vec<String>,
    pub removed_keys: Vec<String>,
    pub removed_files: usize,
    pub removed_bytes: u64,
    pub failures: usize,
}

/// Prune stale generations under base path `base`, keeping
/// `current_key` and the most recently written other
/// generation. Every other generation's main, `.bak`, and
/// `.tmp` files are removed. The current generation is
/// never touched, the legacy unkeyed file is never touched,
/// and failures are counted, not propagated.
pub fn prune_stale_generations(base: &Path, current_key: &str) -> PruneReport {
    let generations = discover_generations(base);
    let mut report = PruneReport::default();
    // Previous generation: newest last-modified among the
    // non-current ones; key order breaks ties so the choice
    // is deterministic.
    let previous = generations
        .iter()
        .filter(|(key, _)| key.as_str() != current_key)
        .max_by(|(ka, fa), (kb, fb)| {
            fa.last_modified()
                .cmp(&fb.last_modified())
                .then_with(|| ka.cmp(kb))
        })
        .map(|(key, _)| key.clone());
    let mut removed_any = false;
    for (key, files) in &generations {
        if key == current_key || Some(key) == previous.as_ref() {
            report.kept_keys.push(key.clone());
            continue;
        }
        let mut removed_this = false;
        for path in files.paths() {
            let bytes = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
            match fs::remove_file(path) {
                Ok(()) => {
                    report.removed_files += 1;
                    report.removed_bytes += bytes;
                    removed_this = true;
                    removed_any = true;
                }
                Err(_) => report.failures += 1,
            }
        }
        if removed_this {
            report.removed_keys.push(key.clone());
        }
    }
    if removed_any {
        fsync_dir(base);
    }
    report
}

/// Where the cache blob lives when the caller does not pick a
/// path: `$IOS_RUNTIME_PIPELINE_CACHE`, else
/// `$IOS_RUNTIME_CACHE_DIR/pipeline-cache.bin`, else a file in
/// the system temp directory. The Android launcher should set
/// one of the variables to the app's files directory so the
/// blob survives with the app's data. Keyed caches derive
/// their per-generation file from this base path (see
/// [`keyed_cache_path`]).
pub fn default_cache_path() -> PathBuf {
    if let Ok(p) = std::env::var("IOS_RUNTIME_PIPELINE_CACHE") {
        if !p.is_empty() {
            return PathBuf::from(p);
        }
    }
    if let Ok(dir) = std::env::var("IOS_RUNTIME_CACHE_DIR") {
        if !dir.is_empty() {
            return PathBuf::from(dir).join("pipeline-cache.bin");
        }
    }
    std::env::temp_dir().join("ios-runtime-pipeline-cache.bin")
}

/// Outcome of an idle-checkpoint poll. A failed write is
/// reported as the `io::Error` itself (the growth stays
/// pending; see `checkpoint_if_idle_at`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckpointOutcome {
    /// The pending growth was written (atomic replace of
    /// the current generation's file).
    Written,
    /// Growth is pending but the quiet delay has not
    /// elapsed since the last addition event (or since the
    /// last failed attempt).
    NotDue,
    /// Nothing is pending: the blob on disk already holds
    /// everything observed.
    NoPendingGrowth,
}

/// Outcome of a bounded final write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuiesceOutcome {
    /// The blob was written inside the budget.
    Written,
    /// The budget ran out before the rename; the previous
    /// good blob (if any) is still the loadable one.
    BudgetExceeded,
}

/// Tracks one on-disk pipeline-cache blob and decides when a
/// fresh `vkGetPipelineCacheData` result is worth writing.
#[derive(Debug)]
pub struct PersistentPipelineCache {
    path: PathBuf,
    /// Base path generation files derive from; equal to
    /// `path` for the legacy unkeyed cache.
    base_path: PathBuf,
    fingerprint: Option<DriverFingerprint>,
    last_written_len: usize,
    total_bytes_written: u64,
    writes: u64,
    /// Clock origin for the `*_at` timestamps, as in the
    /// staging pool: milliseconds since this tracker opened.
    epoch: Instant,
    /// Latest observed blob length above `last_written_len`;
    /// 0 when nothing is unwritten.
    pending_len: usize,
    /// Event time (ms since `epoch`) of the last pipeline
    /// addition that grew `pending_len`. The quiet clock
    /// runs from this stamp, never from observation time.
    last_addition_ms: u64,
    /// Earliest retry time after a failed checkpoint write;
    /// 0 when no failure is outstanding.
    retry_not_before_ms: u64,
}

impl PersistentPipelineCache {
    /// Open the cache at `path`, loading any valid blob.
    /// Returns the tracker (its growth baseline is the loaded
    /// length) and the initial data for
    /// `VkPipelineCacheCreateInfo::pInitialData` (empty when
    /// nothing valid is on disk).
    ///
    /// This is the legacy unkeyed path: the blob at `path`
    /// is offered whatever driver wrote it, and no pruning
    /// runs. Callers that know the active driver should use
    /// [`PersistentPipelineCache::open_keyed`] so a blob
    /// written by another driver generation is never offered.
    pub fn open(path: impl Into<PathBuf>) -> (Self, Vec<u8>) {
        let path = path.into();
        let initial = Self::load_from(&path);
        let last_written_len = initial.len();
        (
            Self {
                base_path: path.clone(),
                path,
                fingerprint: None,
                last_written_len,
                total_bytes_written: 0,
                writes: 0,
                epoch: Instant::now(),
                pending_len: 0,
                last_addition_ms: 0,
                retry_not_before_ms: 0,
            },
            initial,
        )
    }

    /// Open the generation-keyed cache for `fingerprint`
    /// under base path `base_path`. Only that generation's
    /// file (`<stem>-<key><ext>`, then its `.bak`) is loaded:
    /// another generation's blob, and the unkeyed legacy
    /// file, are never offered as initial data. After the
    /// load, stale generations are pruned (current plus most
    /// recent previous kept); pruning failures are ignored.
    pub fn open_keyed(
        base_path: impl Into<PathBuf>,
        fingerprint: &DriverFingerprint,
    ) -> (Self, Vec<u8>) {
        let base_path = base_path.into();
        let path = keyed_cache_path(&base_path, fingerprint);
        let initial = Self::load_from(&path);
        let last_written_len = initial.len();
        let cache = Self {
            path,
            base_path,
            fingerprint: Some(*fingerprint),
            last_written_len,
            total_bytes_written: 0,
            writes: 0,
            epoch: Instant::now(),
            pending_len: 0,
            last_addition_ms: 0,
            retry_not_before_ms: 0,
        };
        cache.prune_stale();
        (cache, initial)
    }

    /// [`PersistentPipelineCache::open_keyed`] at the default
    /// base path (see [`default_cache_path`]).
    pub fn open_keyed_default(fingerprint: &DriverFingerprint) -> (Self, Vec<u8>) {
        Self::open_keyed(default_cache_path(), fingerprint)
    }

    /// The driver generation this cache is keyed to; `None`
    /// for the legacy unkeyed cache.
    pub fn fingerprint(&self) -> Option<&DriverFingerprint> {
        self.fingerprint.as_ref()
    }

    /// The generation key naming this cache's file; `None`
    /// for the legacy unkeyed cache.
    pub fn generation_key(&self) -> Option<String> {
        self.fingerprint.map(|fp| fp.key())
    }

    /// The base path generation files derive from.
    pub fn base_path(&self) -> &Path {
        &self.base_path
    }

    /// Prune stale generations around this cache, keeping
    /// its generation plus the most recent previous one. A
    /// no-op (empty report) for the legacy unkeyed cache.
    pub fn prune_stale(&self) -> PruneReport {
        match self.generation_key() {
            Some(key) => prune_stale_generations(&self.base_path, &key),
            None => PruneReport::default(),
        }
    }

    /// Inspect every generation around this cache (see
    /// [`inspect_generations`]).
    pub fn inspect_generations(&self) -> Vec<GenerationInfo> {
        inspect_generations(&self.base_path)
    }

    /// Load the best valid blob for `path`: main file, then
    /// the `.bak` rotation, then empty.
    pub fn load_from(path: &Path) -> Vec<u8> {
        if let Some(data) = read_valid(path) {
            return data;
        }
        if let Some(data) = read_valid(&sibling_with_suffix(path, ".bak")) {
            return data;
        }
        Vec::new()
    }

    /// Load the best valid blob for this cache's path.
    pub fn load(&self) -> Vec<u8> {
        Self::load_from(&self.path)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Payload length of the last blob written (or loaded at
    /// open). The growth trigger measures against this.
    pub fn last_written_len(&self) -> usize {
        self.last_written_len
    }

    /// Total file bytes written by this tracker (header +
    /// payload per write). The probe gate bounds this against
    /// the final blob size.
    pub fn total_bytes_written(&self) -> u64 {
        self.total_bytes_written
    }

    pub fn writes(&self) -> u64 {
        self.writes
    }

    /// The +25% trigger: true when `current_len` is non-empty
    /// and at least `ceil(last_written_len * 1.25)`. With
    /// nothing written yet, any non-empty blob triggers.
    pub fn should_persist(&self, current_len: usize) -> bool {
        if current_len == 0 {
            return false;
        }
        if self.last_written_len == 0 {
            return true;
        }
        let threshold = (self.last_written_len as u64 * GROWTH_NUM).div_ceil(GROWTH_DEN);
        current_len as u64 >= threshold
    }

    /// Milliseconds on this tracker's clock (since open).
    /// The `*_at` methods take timestamps on this clock.
    pub fn now_ms(&self) -> u64 {
        self.epoch.elapsed().as_millis() as u64
    }

    /// Bytes observed in the blob but not yet written: the
    /// sub-threshold tail an idle checkpoint or `quiesce`
    /// still owes the disk.
    pub fn unwritten_growth_bytes(&self) -> usize {
        self.pending_len.saturating_sub(self.last_written_len)
    }

    /// Record a pipeline-addition event: the blob now holds
    /// `current_len` bytes, and the addition happened at
    /// `event_ms` on this tracker's clock. Only actual
    /// growth past the last observed length moves the quiet
    /// clock; re-observing the same length (a pipeline that
    /// hit the cache, a later pass reading the same blob)
    /// leaves the event stamp where the addition put it.
    pub fn note_growth_at(&mut self, current_len: usize, event_ms: u64) {
        if current_len <= self.last_written_len {
            self.pending_len = 0;
            return;
        }
        if current_len > self.pending_len {
            self.pending_len = current_len;
            self.last_addition_ms = self.last_addition_ms.max(event_ms);
        }
    }

    /// [`PersistentPipelineCache::note_growth_at`] stamped
    /// at the current clock.
    pub fn note_growth(&mut self, current_len: usize) {
        self.note_growth_at(current_len, self.now_ms());
    }

    /// When pending growth becomes checkpointable: one
    /// size-scaled delay after the last addition event, or
    /// after the last failed attempt, whichever is later.
    /// `None` when nothing is pending.
    pub fn checkpoint_deadline_ms(&self) -> Option<u64> {
        if self.pending_len == 0 {
            return None;
        }
        let quiet_deadline = self.last_addition_ms + idle_checkpoint_delay_ms(self.pending_len);
        Some(quiet_deadline.max(self.retry_not_before_ms))
    }

    /// Whether an idle checkpoint is due at `now_ms`.
    pub fn checkpoint_due_at(&self, now_ms: u64) -> bool {
        self.checkpoint_deadline_ms()
            .is_some_and(|deadline| now_ms >= deadline)
    }

    /// Poll the idle checkpoint at `now_ms` with the
    /// current blob `data`. Growth in `data` beyond what
    /// was noted is stamped at `now_ms` (its addition time
    /// is unknown, so the checkpoint waits a full delay
    /// rather than firing early); growth already noted
    /// keeps its event stamp. When due, the blob is
    /// written through the atomic path to this cache's
    /// file — the current generation's file for a keyed
    /// cache — and the pending growth clears. On a write
    /// failure the `io::Error` is returned, the growth
    /// stays pending, and the next attempt waits another
    /// size-scaled delay: no spinning on a broken disk.
    pub fn checkpoint_if_idle_at(
        &mut self,
        now_ms: u64,
        data: &[u8],
    ) -> io::Result<CheckpointOutcome> {
        self.note_growth_at(data.len(), now_ms);
        if self.pending_len == 0 {
            return Ok(CheckpointOutcome::NoPendingGrowth);
        }
        if !self.checkpoint_due_at(now_ms) {
            return Ok(CheckpointOutcome::NotDue);
        }
        match self.write_atomic(data, None) {
            Ok(_) => Ok(CheckpointOutcome::Written),
            Err(err) => {
                self.retry_not_before_ms = now_ms + idle_checkpoint_delay_ms(self.pending_len);
                Err(err)
            }
        }
    }

    /// [`PersistentPipelineCache::checkpoint_if_idle_at`]
    /// at the current clock.
    pub fn checkpoint_if_idle(&mut self, data: &[u8]) -> io::Result<CheckpointOutcome> {
        self.checkpoint_if_idle_at(self.now_ms(), data)
    }

    /// Persist `data` if the growth trigger fires, stamping
    /// the addition at `event_ms`. Sub-threshold growth is
    /// recorded as unwritten growth for the idle checkpoint
    /// instead of being forgotten. Returns whether a write
    /// happened.
    pub fn maybe_persist_at(&mut self, data: &[u8], event_ms: u64) -> io::Result<bool> {
        if !self.should_persist(data.len()) {
            self.note_growth_at(data.len(), event_ms);
            return Ok(false);
        }
        self.persist(data)?;
        Ok(true)
    }

    /// Persist `data` if the growth trigger fires. Returns
    /// whether a write happened.
    pub fn maybe_persist(&mut self, data: &[u8]) -> io::Result<bool> {
        self.maybe_persist_at(data, self.now_ms())
    }

    /// Write `data` unconditionally (atomic replace).
    pub fn persist(&mut self, data: &[u8]) -> io::Result<()> {
        self.write_atomic(data, None).map(|_| ())
    }

    /// Final write on app stop, bounded by `budget`. Writes
    /// even when the growth trigger has not fired (the tail
    /// under +25% is exactly what a clean stop can still
    /// save), but publishes only if the temp file is complete
    /// and fsynced before the deadline; otherwise the
    /// previous good blob stays in place.
    pub fn quiesce(&mut self, data: &[u8], budget: Duration) -> io::Result<QuiesceOutcome> {
        if data.is_empty() && self.last_written_len == 0 {
            return Ok(QuiesceOutcome::Written);
        }
        self.write_atomic(data, Some(Instant::now() + budget))
    }

    /// `quiesce` with [`DEFAULT_QUIESCE_BUDGET`].
    pub fn quiesce_default(&mut self, data: &[u8]) -> io::Result<QuiesceOutcome> {
        self.quiesce(data, DEFAULT_QUIESCE_BUDGET)
    }

    fn write_atomic(
        &mut self,
        data: &[u8],
        deadline: Option<Instant>,
    ) -> io::Result<QuiesceOutcome> {
        if let Some(parent) = self.path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        let tmp = sibling_with_suffix(&self.path, ".tmp");
        let bak = sibling_with_suffix(&self.path, ".bak");
        let encoded = encode(data);
        {
            let mut file = OpenOptions::new()
                .create(true)
                .truncate(true)
                .write(true)
                .open(&tmp)?;
            file.write_all(&encoded)?;
            file.sync_all()?;
        }
        if let Some(deadline) = deadline {
            if Instant::now() > deadline {
                let _ = fs::remove_file(&tmp);
                return Ok(QuiesceOutcome::BudgetExceeded);
            }
        }
        // Keep the previous good blob as the fallback. A main
        // file that no longer validates is not rotated over a
        // good .bak.
        if read_valid(&self.path).is_some() {
            fs::rename(&self.path, &bak)?;
        }
        fs::rename(&tmp, &self.path)?;
        fsync_dir(&self.path);
        self.last_written_len = data.len();
        self.total_bytes_written += encoded.len() as u64;
        self.writes += 1;
        // Everything observed is on disk now: no pending
        // growth, no outstanding retry. (The over-budget
        // quiesce path returns earlier and keeps both.)
        self.pending_len = 0;
        self.retry_not_before_ms = 0;
        // A fresh blob for this generation is the moment
        // older generations become stale. Best-effort: the
        // write already succeeded and pruning must not fail
        // it. The current generation's files are excluded by
        // construction.
        self.prune_stale();
        Ok(QuiesceOutcome::Written)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blob(len: usize, fill: u8) -> Vec<u8> {
        vec![fill; len]
    }

    fn fingerprint(driver_version: u32) -> DriverFingerprint {
        DriverFingerprint::new(
            [
                0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd,
                0xee, 0xff,
            ],
            0x5143,
            0x4301,
            driver_version,
        )
    }

    #[test]
    fn fingerprint_key_is_stable_and_round_trips() {
        let fp = fingerprint(0x12345);
        assert_eq!(
            fp.key(),
            "v5143-d4301-r00012345-00112233445566778899aabbccddeeff"
        );
        assert_eq!(DriverFingerprint::parse_key(&fp.key()), Some(fp));
        // Any field change is a new generation.
        assert_ne!(fingerprint(0x12346).key(), fp.key());
        let mut other_uuid = fp;
        other_uuid.pipeline_cache_uuid[0] ^= 1;
        assert_ne!(other_uuid.key(), fp.key());
        assert_eq!(DriverFingerprint::parse_key("legacy"), None);
        assert_eq!(DriverFingerprint::parse_key("v5143-d4301"), None);
        assert_eq!(DriverFingerprint::parse_key(""), None);
    }

    #[test]
    fn keyed_path_derives_from_base_name() {
        let fp = fingerprint(7);
        let base = Path::new("/data/files/pipeline-cache.bin");
        assert_eq!(
            keyed_cache_path(base, &fp),
            PathBuf::from(format!("/data/files/pipeline-cache-{}.bin", fp.key()))
        );
        let no_ext = Path::new("/data/files/cache");
        assert_eq!(
            keyed_cache_path(no_ext, &fp),
            PathBuf::from(format!("/data/files/cache-{}", fp.key()))
        );
    }

    #[test]
    fn classify_names_each_failure() {
        let encoded = encode(&blob(64, 7));
        assert_eq!(classify_bytes(&encoded), EntryValidity::Ok);
        assert_eq!(classify_bytes(&blob(64, 7)), EntryValidity::BadMagic);
        assert_eq!(
            classify_bytes(&encoded[..encoded.len() - 1]),
            EntryValidity::Truncated
        );
        assert_eq!(classify_bytes(&encoded[..10]), EntryValidity::Truncated);
        let mut corrupt = encoded.clone();
        corrupt[HEADER_LEN] ^= 0xff;
        assert_eq!(classify_bytes(&corrupt), EntryValidity::ChecksumFail);
        assert_eq!(EntryValidity::BadMagic.name(), "bad-magic");
    }

    #[test]
    fn header_detects_truncation_and_corruption() {
        let encoded = encode(&blob(64, 7));
        assert_eq!(decode(&encoded), Some(blob(64, 7)));
        assert_eq!(decode(&encoded[..encoded.len() - 1]), None);
        let mut corrupt = encoded.clone();
        corrupt[HEADER_LEN] ^= 0xff;
        assert_eq!(decode(&corrupt), None);
        assert_eq!(decode(&[]), None);
        assert_eq!(decode(&blob(64, 7)), None);
    }

    #[test]
    fn trigger_is_plus_25_percent() {
        let dir = std::env::temp_dir().join(format!("pipeccache-unit-{}", std::process::id()));
        let path = dir.join("cache.bin");
        let (mut cache, initial) = PersistentPipelineCache::open(&path);
        assert!(initial.is_empty());
        assert!(!cache.should_persist(0));
        assert!(cache.should_persist(1));
        cache.persist(&blob(100, 1)).unwrap();
        assert!(!cache.should_persist(124));
        assert!(cache.should_persist(125));
        cache.persist(&blob(125, 2)).unwrap();
        assert!(!cache.should_persist(156));
        assert!(cache.should_persist(157));
        let _ = fs::remove_dir_all(&dir);
    }

    fn idle_test_cache(name: &str) -> (PathBuf, PersistentPipelineCache) {
        let dir = std::env::temp_dir().join(format!("pipeccache-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("cache.bin");
        let (cache, initial) = PersistentPipelineCache::open(&path);
        assert!(initial.is_empty());
        (dir, cache)
    }

    #[test]
    fn idle_delay_scales_with_blob_size_and_is_bounded() {
        assert_eq!(idle_checkpoint_delay_ms(0), IDLE_CHECKPOINT_BASE_MS);
        assert_eq!(idle_checkpoint_delay_ms(1024), IDLE_CHECKPOINT_BASE_MS + 1);
        assert_eq!(
            idle_checkpoint_delay_ms(1024 * 1024),
            IDLE_CHECKPOINT_BASE_MS + 1024
        );
        let mut previous = 0;
        for len in [
            0,
            1,
            999,
            65_536,
            1 << 20,
            8 << 20,
            64 << 20,
            usize::MAX / 2,
        ] {
            let delay = idle_checkpoint_delay_ms(len);
            assert!(delay >= previous, "delay must not shrink as the blob grows");
            assert!(delay <= IDLE_CHECKPOINT_MAX_MS);
            previous = delay;
        }
        assert_eq!(idle_checkpoint_delay_ms(64 << 20), IDLE_CHECKPOINT_MAX_MS);
    }

    #[test]
    fn sub_threshold_growth_waits_then_checkpoints_once() {
        let (dir, mut cache) = idle_test_cache("idle-once");
        cache.persist(&blob(1000, 1)).unwrap();
        assert_eq!(cache.writes(), 1);
        // +10% growth: under the +25% trigger, so no write.
        let t0 = 10_000;
        assert!(!cache.maybe_persist_at(&blob(1100, 2), t0).unwrap());
        assert_eq!(cache.writes(), 1);
        assert_eq!(cache.unwritten_growth_bytes(), 100);
        assert_eq!(cache.load(), blob(1000, 1));
        let deadline = t0 + idle_checkpoint_delay_ms(1100);
        assert_eq!(cache.checkpoint_deadline_ms(), Some(deadline));
        // Not due before the scaled delay, due at it.
        assert_eq!(
            cache
                .checkpoint_if_idle_at(deadline - 1, &blob(1100, 2))
                .unwrap(),
            CheckpointOutcome::NotDue
        );
        assert_eq!(cache.writes(), 1);
        assert_eq!(
            cache
                .checkpoint_if_idle_at(deadline, &blob(1100, 2))
                .unwrap(),
            CheckpointOutcome::Written
        );
        assert_eq!(cache.writes(), 2);
        assert_eq!(cache.load(), blob(1100, 2));
        assert_eq!(cache.unwritten_growth_bytes(), 0);
        // Exactly once: later polls find nothing pending.
        assert_eq!(
            cache
                .checkpoint_if_idle_at(deadline + 60_000, &blob(1100, 2))
                .unwrap(),
            CheckpointOutcome::NoPendingGrowth
        );
        assert_eq!(cache.writes(), 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn quiet_clock_runs_from_event_time_not_observation() {
        let (dir, mut cache) = idle_test_cache("idle-event-time");
        cache.persist(&blob(1000, 1)).unwrap();
        // The addition happened at 5_000; a later pass
        // re-observes the same blob length at 9_000. The
        // deadline stays anchored to the event.
        cache.note_growth_at(1100, 5_000);
        cache.note_growth_at(1100, 9_000);
        let deadline = 5_000 + idle_checkpoint_delay_ms(1100);
        assert_eq!(cache.checkpoint_deadline_ms(), Some(deadline));
        assert_eq!(
            cache
                .checkpoint_if_idle_at(deadline, &blob(1100, 2))
                .unwrap(),
            CheckpointOutcome::Written
        );
        // A further addition is a new event and moves the
        // clock to its own stamp.
        cache.note_growth_at(1150, 20_000);
        assert_eq!(
            cache.checkpoint_deadline_ms(),
            Some(20_000 + idle_checkpoint_delay_ms(1150))
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_checkpoint_keeps_growth_and_waits_a_delay() {
        let (dir, mut cache) = idle_test_cache("idle-failure");
        cache.persist(&blob(1000, 1)).unwrap();
        let t0 = 10_000;
        cache.note_growth_at(1100, t0);
        let deadline = t0 + idle_checkpoint_delay_ms(1100);
        // A directory where the temp file goes makes the
        // atomic write fail at open.
        let tmp = sibling_with_suffix(cache.path(), ".tmp");
        fs::create_dir_all(&tmp).unwrap();
        assert!(cache
            .checkpoint_if_idle_at(deadline, &blob(1100, 2))
            .is_err());
        assert_eq!(cache.writes(), 1);
        assert_eq!(cache.unwritten_growth_bytes(), 100);
        assert_eq!(cache.load(), blob(1000, 1));
        // No retry before another delay, even with the
        // blockage gone.
        fs::remove_dir_all(&tmp).unwrap();
        let retry_at = deadline + idle_checkpoint_delay_ms(1100);
        assert_eq!(cache.checkpoint_deadline_ms(), Some(retry_at));
        assert_eq!(
            cache
                .checkpoint_if_idle_at(retry_at - 1, &blob(1100, 2))
                .unwrap(),
            CheckpointOutcome::NotDue
        );
        assert_eq!(
            cache
                .checkpoint_if_idle_at(retry_at, &blob(1100, 2))
                .unwrap(),
            CheckpointOutcome::Written
        );
        assert_eq!(cache.load(), blob(1100, 2));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn growth_write_and_quiesce_clear_pending_growth() {
        let (dir, mut cache) = idle_test_cache("idle-clear");
        cache.persist(&blob(1000, 1)).unwrap();
        cache.note_growth_at(1100, 1_000);
        // The immediate +25% write still fires and takes the
        // pending tail with it.
        assert!(cache.maybe_persist_at(&blob(1250, 2), 2_000).unwrap());
        assert_eq!(cache.unwritten_growth_bytes(), 0);
        assert_eq!(cache.checkpoint_deadline_ms(), None);
        // quiesce writes the sub-threshold tail in full.
        cache.note_growth_at(1300, 3_000);
        assert_eq!(cache.unwritten_growth_bytes(), 50);
        assert_eq!(
            cache
                .quiesce(&blob(1300, 3), Duration::from_secs(5))
                .unwrap(),
            QuiesceOutcome::Written
        );
        assert_eq!(cache.load(), blob(1300, 3));
        assert_eq!(
            cache
                .checkpoint_if_idle_at(1_000_000, &blob(1300, 3))
                .unwrap(),
            CheckpointOutcome::NoPendingGrowth
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn idle_checkpoint_writes_current_generation_only() {
        let dir =
            std::env::temp_dir().join(format!("pipeccache-idle-keyed-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let base = dir.join("pipeline-cache.bin");
        let fp_a = fingerprint(1);
        let fp_b = fingerprint(2);
        let (mut cache_b, _) = PersistentPipelineCache::open_keyed(&base, &fp_b);
        cache_b.persist(&blob(500, 9)).unwrap();
        drop(cache_b);
        let (mut cache, _) = PersistentPipelineCache::open_keyed(&base, &fp_a);
        cache.persist(&blob(1000, 1)).unwrap();
        cache.note_growth_at(1100, 7_000);
        let deadline = 7_000 + idle_checkpoint_delay_ms(1100);
        assert_eq!(
            cache
                .checkpoint_if_idle_at(deadline, &blob(1100, 2))
                .unwrap(),
            CheckpointOutcome::Written
        );
        // The checkpoint landed in generation A's file; B's
        // blob is untouched, and reopening A loads the
        // checkpointed tail.
        assert_eq!(cache.load(), blob(1100, 2));
        assert_eq!(
            PersistentPipelineCache::load_from(&keyed_cache_path(&base, &fp_b)),
            blob(500, 9)
        );
        let (_, reopened) = PersistentPipelineCache::open_keyed(&base, &fp_a);
        assert_eq!(reopened, blob(1100, 2));
        let _ = fs::remove_dir_all(&dir);
    }
}
