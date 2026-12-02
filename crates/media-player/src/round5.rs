//! Media round 5: artwork requests and the artwork cache.
//!
//! `MPMediaItemArtwork` hands back an image at a requested
//! size, and every music app caches those by item and
//! size. This round builds that: `ArtworkStore5` holds
//! each item's source artwork as real RGBA pixels,
//! `request_artwork5` scales it to the requested size
//! (aspect-fit inside the bounds, the way
//! `image(at:)` behaves), and `ArtworkCache5` memoizes
//! scaled results under a byte budget with LRU eviction —
//! a request that fits the budget is served from cache,
//! and inserting past the budget evicts the
//! least-recently-used entries until it fits. Sizes are
//! part of the key: the same item at two sizes is two
//! entries, and a request larger than the source returns
//! the source size rather than upscaling.

use crate::MPMediaItem;
use std::collections::HashMap;

/// Source artwork pixels for one item (RGBA, row-major).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtworkPixels5 {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

impl ArtworkPixels5 {
    pub fn new(width: u32, height: u32, pixels: Vec<u8>) -> Option<Self> {
        if pixels.len() != width as usize * height as usize * 4 {
            return None;
        }
        Some(Self {
            width,
            height,
            pixels,
        })
    }

    pub fn solid(width: u32, height: u32, rgba: [u8; 4]) -> Self {
        let mut pixels = vec![0u8; width as usize * height as usize * 4];
        for chunk in pixels.chunks_exact_mut(4) {
            chunk.copy_from_slice(&rgba);
        }
        Self {
            width,
            height,
            pixels,
        }
    }

    pub fn byte_size(&self) -> usize {
        self.pixels.len()
    }

    pub fn pixel(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let off = (y as usize * self.width as usize + x as usize) * 4;
        Some(self.pixels[off..off + 4].try_into().unwrap())
    }
}

/// The aspect-fit output size for a source and bounds,
/// never upscaling past the source.
pub fn artwork_fit_size5(source: (u32, u32), bounds: (u32, u32)) -> (u32, u32) {
    let (sw, sh) = (source.0 as f64, source.1 as f64);
    let (bw, bh) = (bounds.0 as f64, bounds.1 as f64);
    if sw == 0.0 || sh == 0.0 {
        return source;
    }
    let scale = (bw / sw).min(bh / sh).min(1.0);
    (
        (sw * scale).round().max(1.0) as u32,
        (sh * scale).round().max(1.0) as u32,
    )
}

/// Scale artwork to an exact size with nearest neighbor.
pub fn scale_artwork5(source: &ArtworkPixels5, width: u32, height: u32) -> ArtworkPixels5 {
    let mut pixels = vec![0u8; width as usize * height as usize * 4];
    for y in 0..height {
        let sy = (y as u64 * source.height as u64 / height.max(1) as u64) as u32;
        for x in 0..width {
            let sx = (x as u64 * source.width as u64 / width.max(1) as u64) as u32;
            if let Some(px) = source.pixel(sx.min(source.width - 1), sy.min(source.height - 1)) {
                let off = (y as usize * width as usize + x as usize) * 4;
                pixels[off..off + 4].copy_from_slice(&px);
            }
        }
    }
    ArtworkPixels5 {
        width,
        height,
        pixels,
    }
}

/// Source artwork by item id.
#[derive(Debug, Default)]
pub struct ArtworkStore5 {
    sources: HashMap<u64, ArtworkPixels5>,
}

impl ArtworkStore5 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_artwork(&mut self, item_id: u64, artwork: ArtworkPixels5) {
        self.sources.insert(item_id, artwork);
    }

    pub fn source(&self, item_id: u64) -> Option<&ArtworkPixels5> {
        self.sources.get(&item_id)
    }

    pub fn has_artwork(&self, item: &MPMediaItem) -> bool {
        self.sources.contains_key(&item.id)
    }
}

/// Cache statistics.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ArtworkCacheStats5 {
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
    pub bytes_used: usize,
    pub entries: usize,
}

#[derive(Debug)]
struct CacheEntry5 {
    artwork: ArtworkPixels5,
    last_used: u64,
}

/// Scaled-artwork cache under a byte budget, LRU-evicted.
#[derive(Debug)]
pub struct ArtworkCache5 {
    budget_bytes: usize,
    entries: HashMap<(u64, u32, u32), CacheEntry5>,
    clock: u64,
    stats: ArtworkCacheStats5,
}

impl ArtworkCache5 {
    pub fn new(budget_bytes: usize) -> Self {
        Self {
            budget_bytes,
            entries: HashMap::new(),
            clock: 0,
            stats: ArtworkCacheStats5::default(),
        }
    }

    pub fn stats(&self) -> ArtworkCacheStats5 {
        let mut stats = self.stats;
        stats.bytes_used = self.entries.values().map(|e| e.artwork.byte_size()).sum();
        stats.entries = self.entries.len();
        stats
    }

    /// Artwork for an item at the requested bounds: the
    /// aspect-fit size, served from cache when present.
    /// An item with no source artwork returns `None`; a
    /// result larger than the whole budget is returned
    /// uncached.
    pub fn request_artwork5(
        &mut self,
        store: &ArtworkStore5,
        item_id: u64,
        bounds: (u32, u32),
    ) -> Option<ArtworkPixels5> {
        let source = store.source(item_id)?;
        let size = artwork_fit_size5((source.width, source.height), bounds);
        let key = (item_id, size.0, size.1);
        self.clock += 1;
        if let Some(entry) = self.entries.get_mut(&key) {
            entry.last_used = self.clock;
            self.stats.hits += 1;
            return Some(entry.artwork.clone());
        }
        self.stats.misses += 1;
        let scaled = scale_artwork5(source, size.0, size.1);
        if scaled.byte_size() <= self.budget_bytes {
            self.insert(key, scaled.clone());
        }
        Some(scaled)
    }

    fn insert(&mut self, key: (u64, u32, u32), artwork: ArtworkPixels5) {
        self.entries.insert(
            key,
            CacheEntry5 {
                artwork,
                last_used: self.clock,
            },
        );
        while self.entries.values().map(|e| e.artwork.byte_size()).sum::<usize>()
            > self.budget_bytes
        {
            let lru = self
                .entries
                .iter()
                .min_by_key(|(_, e)| e.last_used)
                .map(|(k, _)| *k);
            match lru {
                Some(lru_key) => {
                    self.entries.remove(&lru_key);
                    self.stats.evictions += 1;
                }
                None => break,
            }
        }
    }

    /// Drop every cached size for one item (the item's
    /// artwork changed).
    pub fn invalidate_item(&mut self, item_id: u64) {
        self.entries.retain(|(id, _, _), _| *id != item_id);
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store_with(items: &[(u64, u32, u32, [u8; 4])]) -> ArtworkStore5 {
        let mut store = ArtworkStore5::new();
        for (id, w, h, color) in items {
            store.set_artwork(*id, ArtworkPixels5::solid(*w, *h, *color));
        }
        store
    }

    #[test]
    fn fit_size_never_upscales() {
        assert_eq!(artwork_fit_size5((600, 600), (100, 100)), (100, 100));
        assert_eq!(artwork_fit_size5((600, 300), (100, 100)), (100, 50));
        assert_eq!(artwork_fit_size5((50, 50), (100, 100)), (50, 50));
        assert_eq!(artwork_fit_size5((300, 600), (100, 100)), (50, 100));
    }

    #[test]
    fn cache_hits_and_sizes_are_distinct() {
        let store = store_with(&[(1, 8, 8, [255, 0, 0, 255])]);
        let mut cache = ArtworkCache5::new(1_000_000);
        let first = cache.request_artwork5(&store, 1, (4, 4)).unwrap();
        assert_eq!((first.width, first.height), (4, 4));
        assert_eq!(first.pixel(0, 0), Some([255, 0, 0, 255]));
        let second = cache.request_artwork5(&store, 1, (4, 4)).unwrap();
        assert_eq!(second, first);
        let stats = cache.stats();
        assert_eq!(stats.hits, 1);
        assert_eq!(stats.misses, 1);
        // A different size is a different entry.
        cache.request_artwork5(&store, 1, (2, 2)).unwrap();
        assert_eq!(cache.stats().entries, 2);
        // Missing artwork is None, not an error.
        assert!(cache.request_artwork5(&store, 99, (4, 4)).is_none());
    }

    #[test]
    fn lru_eviction_respects_budget_and_recency() {
        // Each 4x4 entry is 64 bytes; budget holds two.
        let store = store_with(&[
            (1, 8, 8, [255, 0, 0, 255]),
            (2, 8, 8, [0, 255, 0, 255]),
            (3, 8, 8, [0, 0, 255, 255]),
        ]);
        let mut cache = ArtworkCache5::new(128);
        cache.request_artwork5(&store, 1, (4, 4)).unwrap();
        cache.request_artwork5(&store, 2, (4, 4)).unwrap();
        // Touch item 1 so item 2 becomes least recent.
        cache.request_artwork5(&store, 1, (4, 4)).unwrap();
        cache.request_artwork5(&store, 3, (4, 4)).unwrap();
        let stats = cache.stats();
        assert_eq!(stats.entries, 2);
        assert_eq!(stats.evictions, 1);
        assert_eq!(stats.bytes_used, 128);
        // Item 2 was evicted: requesting it misses again.
        let misses_before = cache.stats().misses;
        cache.request_artwork5(&store, 2, (4, 4)).unwrap();
        assert_eq!(cache.stats().misses, misses_before + 1);
    }

    #[test]
    fn oversized_result_is_returned_uncached() {
        let store = store_with(&[(1, 64, 64, [1, 2, 3, 255])]);
        let mut cache = ArtworkCache5::new(16);
        let art = cache.request_artwork5(&store, 1, (64, 64)).unwrap();
        assert_eq!(art.byte_size(), 64 * 64 * 4);
        assert_eq!(cache.stats().entries, 0);
    }

    #[test]
    fn invalidate_drops_item_sizes() {
        let store = store_with(&[(1, 8, 8, [9, 9, 9, 255]), (2, 8, 8, [8, 8, 8, 255])]);
        let mut cache = ArtworkCache5::new(1_000_000);
        cache.request_artwork5(&store, 1, (4, 4)).unwrap();
        cache.request_artwork5(&store, 1, (2, 2)).unwrap();
        cache.request_artwork5(&store, 2, (4, 4)).unwrap();
        cache.invalidate_item(1);
        assert_eq!(cache.stats().entries, 1);
    }
}
