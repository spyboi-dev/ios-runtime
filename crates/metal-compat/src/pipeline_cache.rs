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
//!
//! This module is arch-independent and has no dependencies:
//! the Vulkan side (`vulkan.rs`) owns the `vk::PipelineCache`
//! handle and hands blobs in and out.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Default budget for the final write on app stop.
pub const DEFAULT_QUIESCE_BUDGET: Duration = Duration::from_millis(2500);

/// Growth numerator/denominator for the write trigger:
/// persist when `current >= ceil(last * 5 / 4)`.
const GROWTH_NUM: u64 = 5;
const GROWTH_DEN: u64 = 4;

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

/// Decode one cache file's bytes. Returns `None` on any
/// mismatch: bad magic, length disagreement (truncation or
/// trailing bytes), or checksum failure.
fn decode(bytes: &[u8]) -> Option<Vec<u8>> {
    if bytes.len() < HEADER_LEN {
        return None;
    }
    if &bytes[0..8] != MAGIC {
        return None;
    }
    let len = u64::from_le_bytes(bytes[8..16].try_into().ok()?) as usize;
    let want = u64::from_le_bytes(bytes[16..24].try_into().ok()?);
    if bytes.len() != HEADER_LEN + len {
        return None;
    }
    let payload = &bytes[HEADER_LEN..];
    if checksum(payload) != want {
        return None;
    }
    Some(payload.to_vec())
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

/// Where the cache blob lives when the caller does not pick a
/// path: `$IOS_RUNTIME_PIPELINE_CACHE`, else
/// `$IOS_RUNTIME_CACHE_DIR/pipeline-cache.bin`, else a file in
/// the system temp directory. The Android launcher should set
/// one of the variables to the app's files directory so the
/// blob survives with the app's data.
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
    last_written_len: usize,
    total_bytes_written: u64,
    writes: u64,
}

impl PersistentPipelineCache {
    /// Open the cache at `path`, loading any valid blob.
    /// Returns the tracker (its growth baseline is the loaded
    /// length) and the initial data for
    /// `VkPipelineCacheCreateInfo::pInitialData` (empty when
    /// nothing valid is on disk).
    pub fn open(path: impl Into<PathBuf>) -> (Self, Vec<u8>) {
        let path = path.into();
        let initial = Self::load_from(&path);
        let last_written_len = initial.len();
        (
            Self {
                path,
                last_written_len,
                total_bytes_written: 0,
                writes: 0,
            },
            initial,
        )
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

    /// Persist `data` if the growth trigger fires. Returns
    /// whether a write happened.
    pub fn maybe_persist(&mut self, data: &[u8]) -> io::Result<bool> {
        if !self.should_persist(data.len()) {
            return Ok(false);
        }
        self.persist(data)?;
        Ok(true)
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
        Ok(QuiesceOutcome::Written)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blob(len: usize, fill: u8) -> Vec<u8> {
        vec![fill; len]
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
}
