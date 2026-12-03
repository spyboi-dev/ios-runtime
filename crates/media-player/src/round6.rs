//! Round 6: artwork variants with size negotiation.
//!
//! A media item's artwork exists at several sizes: the
//! library keeps a small thumbnail, a medium image, and
//! the full-resolution original. When a view asks for
//! artwork at a target size, the right variant is the
//! smallest one that covers the target, so the view
//! downscales (cheap, sharp) instead of upscaling (blurry)
//! or decoding the original for a 40-point thumbnail.
//! Only when no variant covers the target does the
//! largest variant serve, upscaled by the view.
//!
//! This round models the variant set and the negotiation:
//! variants register per item with pixel validation, a
//! negotiation picks the covering variant and scales it
//! aspect-fit into the target bounds with the round 5
//! scaler, and the report says which variant served and
//! whether the result is a downscale, exact, or upscale.
//! `ArtworkCatalog6` holds variant sets per item id and
//! negotiates through the round 5 cache shape: results
//! are keyed by item and negotiated size.

use crate::round5::{artwork_fit_size5, scale_artwork5, ArtworkPixels5};
use crate::MediaPlayerError;
use std::collections::HashMap;

/// One artwork size variant for an item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtworkVariant6 {
    pub pixels: ArtworkPixels5,
}

impl ArtworkVariant6 {
    pub fn new(pixels: ArtworkPixels5) -> Self {
        Self { pixels }
    }

    pub fn width(&self) -> u32 {
        self.pixels.width
    }

    pub fn height(&self) -> u32 {
        self.pixels.height
    }

    /// Does this variant cover a target size in both
    /// dimensions?
    pub fn covers6(&self, target: (u32, u32)) -> bool {
        self.width() >= target.0 && self.height() >= target.1
    }

    fn area(&self) -> u64 {
        self.width() as u64 * self.height() as u64
    }
}

/// How a negotiated result relates to its source variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArtworkScaleKind6 {
    /// The variant already had the output size.
    Exact,
    /// The variant was larger and scaled down.
    Downscale,
    /// No variant covered the target; the largest served
    /// at its own size and the view must upscale.
    UpscaleNeeded,
}

/// The outcome of one negotiation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtworkNegotiation6 {
    pub image: ArtworkPixels5,
    /// Index of the serving variant in the set's sorted
    /// order (ascending area).
    pub variant_index: usize,
    pub kind: ArtworkScaleKind6,
}

/// The artwork variants of one item, kept sorted by
/// ascending area.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ArtworkSet6 {
    variants: Vec<ArtworkVariant6>,
}

impl ArtworkSet6 {
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a variant. A variant with the same dimensions
    /// as an existing one replaces it: one image per size.
    pub fn add_variant6(&mut self, variant: ArtworkVariant6) {
        if let Some(existing) = self
            .variants
            .iter_mut()
            .find(|v| v.width() == variant.width() && v.height() == variant.height())
        {
            *existing = variant;
        } else {
            self.variants.push(variant);
        }
        self.variants.sort_by_key(|v| v.area());
    }

    pub fn variant_count6(&self) -> usize {
        self.variants.len()
    }

    /// Variant sizes in ascending area order.
    pub fn sizes6(&self) -> Vec<(u32, u32)> {
        self.variants.iter().map(|v| (v.width(), v.height())).collect()
    }

    pub fn largest6(&self) -> Option<&ArtworkVariant6> {
        self.variants.last()
    }

    /// Negotiate artwork for a target size: the smallest
    /// variant covering the target serves, scaled
    /// aspect-fit into the bounds; when none covers, the
    /// largest serves at its own size. Returns None for an
    /// empty set or a zero target dimension.
    pub fn negotiate6(&self, target: (u32, u32)) -> Option<ArtworkNegotiation6> {
        if target.0 == 0 || target.1 == 0 {
            return None;
        }
        let covering = self
            .variants
            .iter()
            .position(|v| v.covers6(target));
        let (index, kind) = match covering {
            Some(i) => (i, ArtworkScaleKind6::Downscale),
            None => {
                if self.variants.is_empty() {
                    return None;
                }
                (self.variants.len() - 1, ArtworkScaleKind6::UpscaleNeeded)
            }
        };
        let variant = &self.variants[index];
        let out_size = artwork_fit_size5((variant.width(), variant.height()), target);
        let kind = if out_size == (variant.width(), variant.height()) {
            if kind == ArtworkScaleKind6::UpscaleNeeded {
                ArtworkScaleKind6::UpscaleNeeded
            } else {
                ArtworkScaleKind6::Exact
            }
        } else {
            kind
        };
        let image = if out_size == (variant.width(), variant.height()) {
            variant.pixels.clone()
        } else {
            scale_artwork5(&variant.pixels, out_size.0, out_size.1)
        };
        Some(ArtworkNegotiation6 {
            image,
            variant_index: index,
            kind,
        })
    }
}

/// Variant sets per item id, with negotiation results
/// memoized by (item, target size) the way the round 5
/// cache keys scaled artwork.
#[derive(Debug, Default)]
pub struct ArtworkCatalog6 {
    sets: HashMap<u64, ArtworkSet6>,
    memo: HashMap<(u64, u32, u32), ArtworkNegotiation6>,
    pub memo_hits: usize,
    pub memo_misses: usize,
}

impl ArtworkCatalog6 {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a variant for an item. The pixels must be
    /// a well-formed RGBA buffer (ArtworkPixels5::new
    /// enforces the length); zero dimensions are refused.
    pub fn add_variant6(
        &mut self,
        item_id: u64,
        pixels: ArtworkPixels5,
    ) -> Result<(), MediaPlayerError> {
        if pixels.width == 0 || pixels.height == 0 {
            return Err(MediaPlayerError::InvalidArtwork(
                "artwork variant has a zero dimension".to_string(),
            ));
        }
        self.sets
            .entry(item_id)
            .or_default()
            .add_variant6(ArtworkVariant6::new(pixels));
        // A new variant can change past negotiations.
        self.memo.retain(|(id, _, _), _| *id != item_id);
        Ok(())
    }

    pub fn set6(&self, item_id: u64) -> Option<&ArtworkSet6> {
        self.sets.get(&item_id)
    }

    /// Negotiate artwork for an item at a target size,
    /// memoized per (item, target).
    pub fn artwork6(&mut self, item_id: u64, target: (u32, u32)) -> Option<ArtworkNegotiation6> {
        let key = (item_id, target.0, target.1);
        if let Some(hit) = self.memo.get(&key) {
            self.memo_hits += 1;
            return Some(hit.clone());
        }
        self.memo_misses += 1;
        let result = self.sets.get(&item_id)?.negotiate6(target)?;
        self.memo.insert(key, result.clone());
        Some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn variant(w: u32, h: u32, shade: u8) -> ArtworkVariant6 {
        ArtworkVariant6::new(ArtworkPixels5::solid(w, h, [shade, shade, shade, 255]))
    }

    fn three_sizes() -> ArtworkSet6 {
        let mut set = ArtworkSet6::new();
        set.add_variant6(variant(600, 600, 30));
        set.add_variant6(variant(100, 100, 10));
        set.add_variant6(variant(300, 300, 20));
        set
    }

    #[test]
    fn variants_sort_and_replace_by_size() {
        let mut set = three_sizes();
        assert_eq!(set.sizes6(), vec![(100, 100), (300, 300), (600, 600)]);
        set.add_variant6(variant(300, 300, 99));
        assert_eq!(set.variant_count6(), 3);
        let n = set.negotiate6((300, 300)).unwrap();
        assert_eq!(n.image.pixel(0, 0), Some([99, 99, 99, 255]));
    }

    #[test]
    fn negotiation_picks_smallest_covering_variant() {
        let set = three_sizes();
        // Target 150: the 300 variant covers, the 100 does not.
        let n = set.negotiate6((150, 150)).unwrap();
        assert_eq!(n.variant_index, 1);
        assert_eq!(n.kind, ArtworkScaleKind6::Downscale);
        assert_eq!((n.image.width, n.image.height), (150, 150));
        assert_eq!(n.image.pixel(0, 0), Some([20, 20, 20, 255]));
        // Target 80: the 100 variant serves.
        let n = set.negotiate6((80, 80)).unwrap();
        assert_eq!(n.variant_index, 0);
        assert_eq!(n.image.pixel(0, 0), Some([10, 10, 10, 255]));
    }

    #[test]
    fn exact_size_serves_without_scaling() {
        let set = three_sizes();
        let n = set.negotiate6((600, 600)).unwrap();
        assert_eq!(n.kind, ArtworkScaleKind6::Exact);
        assert_eq!(n.variant_index, 2);
    }

    #[test]
    fn oversized_target_falls_back_to_largest() {
        let set = three_sizes();
        let n = set.negotiate6((1200, 1200)).unwrap();
        assert_eq!(n.kind, ArtworkScaleKind6::UpscaleNeeded);
        assert_eq!(n.variant_index, 2);
        // Served at the source size, never upscaled here.
        assert_eq!((n.image.width, n.image.height), (600, 600));
    }

    #[test]
    fn negotiation_aspect_fits_nonsquare_targets() {
        let mut set = ArtworkSet6::new();
        set.add_variant6(variant(400, 200, 40));
        let n = set.negotiate6((100, 100)).unwrap();
        // 400x200 into 100x100 bounds fits at 100x50.
        assert_eq!((n.image.width, n.image.height), (100, 50));
        assert_eq!(n.kind, ArtworkScaleKind6::Downscale);
    }

    #[test]
    fn empty_set_and_zero_target_negotiate_to_none() {
        let set = ArtworkSet6::new();
        assert!(set.negotiate6((100, 100)).is_none());
        let set = three_sizes();
        assert!(set.negotiate6((0, 100)).is_none());
    }

    #[test]
    fn catalog_memoizes_and_invalidates_on_new_variant() {
        let mut catalog = ArtworkCatalog6::new();
        catalog.add_variant6(7, ArtworkPixels5::solid(600, 600, [30, 30, 30, 255])).unwrap();
        let first = catalog.artwork6(7, (100, 100)).unwrap();
        assert_eq!(first.variant_index, 0);
        let second = catalog.artwork6(7, (100, 100)).unwrap();
        assert_eq!(second, first);
        assert_eq!(catalog.memo_hits, 1);
        assert_eq!(catalog.memo_misses, 1);
        // Adding a 100px variant changes the negotiation.
        catalog.add_variant6(7, ArtworkPixels5::solid(100, 100, [10, 10, 10, 255])).unwrap();
        let third = catalog.artwork6(7, (100, 100)).unwrap();
        assert_eq!(third.kind, ArtworkScaleKind6::Exact);
        assert_eq!(third.image.pixel(0, 0), Some([10, 10, 10, 255]));
        assert!(catalog.artwork6(999, (100, 100)).is_none());
    }
}
