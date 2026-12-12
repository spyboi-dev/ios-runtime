//! `NSURLCache`.
//!
//! Milestone 25. In-memory entries plus a disk store under one
//! directory, one file per URL. A response is cacheable when it is
//! a 200 with a `Cache-Control: max-age` or an `Expires` header;
//! freshness is checked against a caller-controlled clock. Eviction
//! is oldest-first when the store passes its capacity. The disk
//! format is a length-prefixed binary record (status, stored time,
//! max age, headers, body), written and read by this module only.

use crate::cookies::parse_http_date;
use crate::{NetworkError, UrlResponse};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Cache policy, as in `NSURLRequest`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UrlCachePolicy {
    /// Use the cached response when it is fresh, else fetch.
    #[default]
    UseProtocolCachePolicy,
    /// Always fetch; the response replaces the cached one.
    ReloadIgnoringLocalCacheData,
    /// Cached response when one exists, else fetch.
    ReturnCacheDataElseLoad,
    /// Cached response only; a miss is an error.
    ReturnCacheDataDontLoad,
}

/// One cached response.
#[derive(Debug, Clone)]
pub struct CachedResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub stored_at: u64,
    /// Seconds the entry stays fresh after `stored_at`.
    pub max_age: u64,
}

impl CachedResponse {
    /// Fresh while `now` is before `stored_at + max_age`.
    pub fn is_fresh(&self, now: u64) -> bool {
        now < self.stored_at.saturating_add(self.max_age)
    }

    /// Build a cacheable entry from a response, or None when the
    /// response must not be cached (non-200, `no-store`, or no
    /// freshness information).
    pub fn from_response(response: &UrlResponse, now: u64) -> Option<Self> {
        if response.status != 200 {
            return None;
        }
        if let Some(cc) = response.header("Cache-Control") {
            if cc.split(',').any(|d| d.trim() == "no-store") {
                return None;
            }
        }
        let max_age = parse_freshness(response, now)?;
        Some(CachedResponse {
            status: response.status,
            headers: response.headers.clone(),
            body: response.body.clone(),
            stored_at: now,
            max_age,
        })
    }

    pub fn to_response(&self) -> UrlResponse {
        UrlResponse {
            status: self.status,
            headers: self.headers.clone(),
            body: self.body.clone(),
        }
    }
}

/// Freshness seconds from `Cache-Control: max-age` or `Expires`.
fn parse_freshness(response: &UrlResponse, now: u64) -> Option<u64> {
    if let Some(cc) = response.header("Cache-Control") {
        for directive in cc.split(',') {
            let directive = directive.trim();
            if let Some(n) = directive.strip_prefix("max-age=") {
                return n.trim().parse::<u64>().ok();
            }
        }
    }
    if let Some(expires) = response.header("Expires") {
        if let Some(epoch) = parse_http_date(expires) {
            return Some(epoch.saturating_sub(now));
        }
    }
    None
}

/// FNV-1a hash, for disk file names.
fn fnv_hash(text: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for b in text.bytes() {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100_0000_01b3);
    }
    hash
}

/// True for a file name this cache could have written: exactly
/// 16 lowercase hex digits plus `.cache` (see `file_name`).
fn is_cache_file_name(name: &str) -> bool {
    let Some(stem) = name.strip_suffix(".cache") else {
        return false;
    };
    stem.len() == 16
        && stem
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The cache: memory entries, an optional disk directory, and a
/// byte capacity enforced by oldest-first eviction.
pub struct UrlCache {
    dir: Option<PathBuf>,
    capacity: usize,
    entries: HashMap<String, CachedResponse>,
    order: Vec<String>,
    used: usize,
    now: u64,
    /// Disk file names this cache wrote or successfully loaded
    /// this session. Only these are ever removed from disk;
    /// foreign files in the directory are never touched.
    owned_files: HashSet<String>,
}

impl UrlCache {
    /// Memory-only cache.
    pub fn new(capacity: usize) -> Self {
        Self {
            dir: None,
            capacity,
            entries: HashMap::new(),
            order: Vec::new(),
            used: 0,
            now: 0,
            owned_files: HashSet::new(),
        }
    }

    /// Cache backed by `dir`, loading entries already on disk.
    /// The directory is created when it does not exist.
    pub fn with_dir(dir: &Path, capacity: usize) -> Self {
        let mut cache = Self {
            dir: Some(dir.to_path_buf()),
            capacity,
            entries: HashMap::new(),
            order: Vec::new(),
            used: 0,
            now: 0,
            owned_files: HashSet::new(),
        };
        if let Ok(read) = std::fs::read_dir(dir) {
            let mut files: Vec<PathBuf> = read
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.extension().map(|e| e == "cache").unwrap_or(false))
                .collect();
            files.sort();
            for path in files {
                if let Ok(bytes) = std::fs::read(&path) {
                    if let Ok((url, entry)) = decode_entry(&bytes) {
                        // Loaded this session: owned, but only
                        // when the name is one this cache writes.
                        // A decodable file under a foreign name
                        // has unproven identity and stays.
                        if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                            if is_cache_file_name(name) {
                                cache.owned_files.insert(name.to_string());
                            }
                        }
                        cache.used += entry.body.len();
                        cache.order.push(url.clone());
                        cache.entries.insert(url, entry);
                    }
                }
            }
        }
        cache.evict();
        cache
    }

    /// Caller-controlled clock, seconds since epoch.
    pub fn set_now(&mut self, now: u64) {
        self.now = now;
    }

    /// Store a response under its URL when it is cacheable.
    /// Returns true when an entry was stored.
    pub fn store(&mut self, url: &str, response: &UrlResponse) -> bool {
        let Some(entry) = CachedResponse::from_response(response, self.now) else {
            return false;
        };
        self.remove(url);
        self.used += entry.body.len();
        self.order.push(url.to_string());
        self.entries.insert(url.to_string(), entry.clone());
        if let Some(dir) = &self.dir {
            let _ = std::fs::create_dir_all(dir);
            let name = file_name(url);
            if std::fs::write(dir.join(&name), encode_entry(url, &entry)).is_ok() {
                self.owned_files.insert(name);
            }
        }
        self.evict();
        true
    }

    /// A cached entry, regardless of freshness.
    pub fn cached(&self, url: &str) -> Option<&CachedResponse> {
        self.entries.get(url)
    }

    /// A fresh cached entry, or None.
    pub fn fresh(&self, url: &str) -> Option<&CachedResponse> {
        self.entries.get(url).filter(|e| e.is_fresh(self.now))
    }

    /// Remove one entry. Returns true when one was stored.
    pub fn remove(&mut self, url: &str) -> bool {
        let Some(entry) = self.entries.remove(url) else {
            return false;
        };
        self.used = self.used.saturating_sub(entry.body.len());
        self.order.retain(|u| u != url);
        if let Some(dir) = &self.dir {
            let name = file_name(url);
            // The file name derives from a tracked entry, so it
            // is ours; drop the ownership record with the file.
            let _ = std::fs::remove_file(dir.join(&name));
            self.owned_files.remove(&name);
        }
        true
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
        self.used = 0;
        if let Some(dir) = &self.dir {
            // Remove only files this cache wrote or loaded this
            // session. Foreign files (including 16-hex `.cache`
            // files this session never touched, whose identity
            // cannot be proven) are left in place.
            for name in self.owned_files.drain() {
                if is_cache_file_name(&name) {
                    let _ = std::fs::remove_file(dir.join(&name));
                }
            }
        } else {
            self.owned_files.clear();
        }
    }

    pub fn entry_count(&self) -> usize {
        self.entries.len()
    }

    pub fn used_bytes(&self) -> usize {
        self.used
    }

    fn evict(&mut self) {
        while self.used > self.capacity && !self.order.is_empty() {
            let oldest = self.order.remove(0);
            if let Some(entry) = self.entries.remove(&oldest) {
                self.used = self.used.saturating_sub(entry.body.len());
                if let Some(dir) = &self.dir {
                    let name = file_name(&oldest);
                    let _ = std::fs::remove_file(dir.join(&name));
                    self.owned_files.remove(&name);
                }
            }
        }
    }
}

fn file_name(url: &str) -> String {
    format!("{:016x}.cache", fnv_hash(url))
}

fn encode_entry(url: &str, entry: &CachedResponse) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"URLCACHE1\n");
    push_u32(&mut out, url.len() as u32);
    out.extend_from_slice(url.as_bytes());
    push_u32(&mut out, entry.status as u32);
    push_u64(&mut out, entry.stored_at);
    push_u64(&mut out, entry.max_age);
    push_u32(&mut out, entry.headers.len() as u32);
    for (name, value) in &entry.headers {
        push_u32(&mut out, name.len() as u32);
        out.extend_from_slice(name.as_bytes());
        push_u32(&mut out, value.len() as u32);
        out.extend_from_slice(value.as_bytes());
    }
    push_u64(&mut out, entry.body.len() as u64);
    out.extend_from_slice(&entry.body);
    out
}

fn push_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn push_u64(out: &mut Vec<u8>, v: u64) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn decode_entry(bytes: &[u8]) -> Result<(String, CachedResponse), NetworkError> {
    let invalid = || NetworkError::Transport("bad cache entry".to_string());
    let rest = bytes.strip_prefix(b"URLCACHE1\n").ok_or_else(invalid)?;
    let mut pos = 0usize;
    let take_u32 = |pos: &mut usize| -> Result<u32, NetworkError> {
        let end = pos.checked_add(4).ok_or_else(invalid)?;
        let v = u32::from_le_bytes(rest.get(*pos..end).ok_or_else(invalid)?.try_into().unwrap());
        *pos = end;
        Ok(v)
    };
    let take_u64 = |pos: &mut usize| -> Result<u64, NetworkError> {
        let end = pos.checked_add(8).ok_or_else(invalid)?;
        let v = u64::from_le_bytes(rest.get(*pos..end).ok_or_else(invalid)?.try_into().unwrap());
        *pos = end;
        Ok(v)
    };
    let take_bytes = |pos: &mut usize, len: usize| -> Result<Vec<u8>, NetworkError> {
        let end = pos.checked_add(len).ok_or_else(invalid)?;
        let v = rest.get(*pos..end).ok_or_else(invalid)?.to_vec();
        *pos = end;
        Ok(v)
    };
    let url_len = take_u32(&mut pos)? as usize;
    let url = String::from_utf8(take_bytes(&mut pos, url_len)?).map_err(|_| invalid())?;
    let status = take_u32(&mut pos)? as u16;
    let stored_at = take_u64(&mut pos)?;
    let max_age = take_u64(&mut pos)?;
    let header_count = take_u32(&mut pos)?;
    let mut headers = Vec::new();
    for _ in 0..header_count {
        let nlen = take_u32(&mut pos)? as usize;
        let name = String::from_utf8(take_bytes(&mut pos, nlen)?).map_err(|_| invalid())?;
        let vlen = take_u32(&mut pos)? as usize;
        let value = String::from_utf8(take_bytes(&mut pos, vlen)?).map_err(|_| invalid())?;
        headers.push((name, value));
    }
    let body_len = take_u64(&mut pos)? as usize;
    let body = take_bytes(&mut pos, body_len)?;
    Ok((
        url,
        CachedResponse {
            status,
            headers,
            body,
            stored_at,
            max_age,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response(body: &str, max_age: u64) -> UrlResponse {
        UrlResponse {
            status: 200,
            headers: vec![(
                "Cache-Control".to_string(),
                format!("max-age={max_age}"),
            )],
            body: body.as_bytes().to_vec(),
        }
    }

    #[test]
    fn fresh_then_stale_by_clock() {
        let mut cache = UrlCache::new(1024);
        cache.set_now(1000);
        assert!(cache.store("http://example.com/a", &response("hello", 60)));
        assert_eq!(
            cache.fresh("http://example.com/a").unwrap().body,
            b"hello"
        );
        cache.set_now(1059);
        assert!(cache.fresh("http://example.com/a").is_some());
        cache.set_now(1060);
        assert!(cache.fresh("http://example.com/a").is_none());
        assert!(cache.cached("http://example.com/a").is_some());
    }

    #[test]
    fn non_cacheable_responses_are_not_stored() {
        let mut cache = UrlCache::new(1024);
        cache.set_now(0);
        let not_found = UrlResponse {
            status: 404,
            headers: vec![("Cache-Control".to_string(), "max-age=60".to_string())],
            body: b"no".to_vec(),
        };
        assert!(!cache.store("http://example.com/404", &not_found));
        let no_store = UrlResponse {
            status: 200,
            headers: vec![("Cache-Control".to_string(), "no-store".to_string())],
            body: b"no".to_vec(),
        };
        assert!(!cache.store("http://example.com/ns", &no_store));
        let no_freshness = UrlResponse {
            status: 200,
            headers: vec![],
            body: b"no".to_vec(),
        };
        assert!(!cache.store("http://example.com/nf", &no_freshness));
        assert_eq!(cache.entry_count(), 0);
    }

    #[test]
    fn eviction_is_oldest_first() {
        let mut cache = UrlCache::new(10);
        cache.set_now(0);
        assert!(cache.store("http://example.com/1", &response("12345", 60)));
        assert!(cache.store("http://example.com/2", &response("67890", 60)));
        // 10 bytes used, at capacity; one more byte evicts the first.
        assert!(cache.store("http://example.com/3", &response("x", 60)));
        assert!(cache.cached("http://example.com/1").is_none());
        assert!(cache.cached("http://example.com/2").is_some());
        assert!(cache.cached("http://example.com/3").is_some());
        assert_eq!(cache.used_bytes(), 6);
    }

    #[test]
    fn clear_removes_only_owned_files() {
        let dir = std::env::temp_dir().join("ios-runtime-cache-ownership-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut cache = UrlCache::with_dir(&dir, 1024);
        cache.set_now(100);
        assert!(cache.store("http://example.com/a", &response("alpha", 60)));
        assert!(cache.store("http://example.com/b", &response("beta", 60)));
        let owned_a = dir.join(file_name("http://example.com/a"));
        let owned_b = dir.join(file_name("http://example.com/b"));
        assert!(owned_a.is_file() && owned_b.is_file());
        // Foreign files planted in the cache directory: a plain
        // file, a 16-hex `.cache` file this session never wrote
        // or loaded, and a non-hex `.cache` file.
        std::fs::write(dir.join("foreign.txt"), b"not yours").unwrap();
        std::fs::write(dir.join("0123456789abcdef.cache"), b"planted").unwrap();
        std::fs::write(dir.join("nothexname.cache"), b"planted").unwrap();
        cache.clear();
        assert_eq!(cache.entry_count(), 0);
        assert!(!owned_a.exists());
        assert!(!owned_b.exists());
        assert_eq!(
            std::fs::read(dir.join("foreign.txt")).unwrap(),
            b"not yours"
        );
        assert_eq!(
            std::fs::read(dir.join("0123456789abcdef.cache")).unwrap(),
            b"planted"
        );
        assert_eq!(
            std::fs::read(dir.join("nothexname.cache")).unwrap(),
            b"planted"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clear_removes_files_loaded_this_session() {
        let dir = std::env::temp_dir().join("ios-runtime-cache-loaded-test");
        let _ = std::fs::remove_dir_all(&dir);
        {
            let mut cache = UrlCache::with_dir(&dir, 1024);
            cache.set_now(200);
            assert!(cache.store("http://example.com/d", &response("disk", 60)));
        }
        let loaded = dir.join(file_name("http://example.com/d"));
        assert!(loaded.is_file());
        // Planted after the first session: undecodable 16-hex
        // file the next session cannot load, so its identity is
        // unproven and it must survive clear.
        std::fs::write(dir.join("fedcba9876543210.cache"), b"garbage").unwrap();
        std::fs::write(dir.join("foreign.txt"), b"not yours").unwrap();
        let mut cache = UrlCache::with_dir(&dir, 1024);
        assert_eq!(cache.entry_count(), 1);
        cache.clear();
        assert!(!loaded.exists());
        assert_eq!(
            std::fs::read(dir.join("fedcba9876543210.cache")).unwrap(),
            b"garbage"
        );
        assert_eq!(
            std::fs::read(dir.join("foreign.txt")).unwrap(),
            b"not yours"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn disk_store_survives_reopen() {
        let dir = std::env::temp_dir().join("ios-runtime-cache-test");
        let _ = std::fs::remove_dir_all(&dir);
        {
            let mut cache = UrlCache::with_dir(&dir, 1024);
            cache.set_now(500);
            assert!(cache.store("http://example.com/d", &response("disk", 60)));
        }
        let cache = UrlCache::with_dir(&dir, 1024);
        let entry = cache.cached("http://example.com/d").unwrap();
        assert_eq!(entry.body, b"disk");
        assert_eq!(entry.stored_at, 500);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
