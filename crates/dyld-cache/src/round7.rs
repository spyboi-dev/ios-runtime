//! Dyld-cache round 7 (Milestone 98): install-name index
//! lookup over cache images and address-to-image
//! resolution.
//!
//! The cache's image list is searched by install name
//! whenever a dependent library names a cache dylib. An
//! exact path match wins; failing that, the leaf name
//! (the final path component) matches, which is how
//! `@rpath`-style references and leaf-only install names
//! resolve. Several images sharing a leaf name make the
//! lookup ambiguous rather than silently picking one.
//!
//! Address resolution answers which cache image contains
//! a slid address, with the offset into the image, by
//! binary search over the images' load ranges.

use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheImage7 {
    pub path: String,
    pub uuid: [u8; 16],
    pub base: u64,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallLookup7 {
    Exact(usize),
    Leaf(usize),
    Ambiguous(Vec<usize>),
    Missing,
}

/// An index over cache images by install name and UUID.
#[derive(Debug, Default)]
pub struct InstallNameIndex7 {
    images: Vec<CacheImage7>,
    by_path: HashMap<String, usize>,
    by_leaf: HashMap<String, Vec<usize>>,
    by_uuid: HashMap<[u8; 16], Vec<usize>>,
}

fn leaf7(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

impl InstallNameIndex7 {
    pub fn new(images: Vec<CacheImage7>) -> Self {
        let mut by_path = HashMap::new();
        let mut by_leaf: HashMap<String, Vec<usize>> = HashMap::new();
        let mut by_uuid: HashMap<[u8; 16], Vec<usize>> = HashMap::new();
        for (index, image) in images.iter().enumerate() {
            by_path.entry(image.path.clone()).or_insert(index);
            by_leaf
                .entry(leaf7(&image.path).to_string())
                .or_default()
                .push(index);
            by_uuid.entry(image.uuid).or_default().push(index);
        }
        Self {
            images,
            by_path,
            by_leaf,
            by_uuid,
        }
    }

    pub fn len(&self) -> usize {
        self.images.len()
    }

    pub fn is_empty(&self) -> bool {
        self.images.is_empty()
    }

    pub fn image(&self, index: usize) -> Option<&CacheImage7> {
        self.images.get(index)
    }

    /// Look up an install name: exact path first, then a
    /// unique leaf-name match; several leaf matches are
    /// ambiguous.
    pub fn lookup7(&self, install_name: &str) -> InstallLookup7 {
        if let Some(&index) = self.by_path.get(install_name) {
            return InstallLookup7::Exact(index);
        }
        match self.by_leaf.get(leaf7(install_name)) {
            None => InstallLookup7::Missing,
            Some(indices) if indices.len() == 1 => InstallLookup7::Leaf(indices[0]),
            Some(indices) => InstallLookup7::Ambiguous(indices.clone()),
        }
    }

    /// Every image carrying `uuid`; more than one is a
    /// cache defect the caller reports.
    pub fn by_uuid7(&self, uuid: &[u8; 16]) -> Vec<usize> {
        self.by_uuid.get(uuid).cloned().unwrap_or_default()
    }

    /// Leaf names shared by several images, sorted.
    pub fn ambiguous_leaves7(&self) -> Vec<String> {
        let mut leaves: Vec<String> = self
            .by_leaf
            .iter()
            .filter(|(_, indices)| indices.len() > 1)
            .map(|(leaf, _)| leaf.clone())
            .collect();
        leaves.sort();
        leaves
    }
}

/// The image containing `address` in a list sorted by
/// base, with the offset into the image. Binary search
/// over load ranges; gaps between images resolve to
/// `None`.
pub fn image_containing7(images: &[CacheImage7], address: u64) -> Option<(usize, u64)> {
    // Last image whose base is at or below the address.
    let mut lo = 0usize;
    let mut hi = images.len();
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if images[mid].base <= address {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    if lo == 0 {
        return None;
    }
    let index = lo - 1;
    let image = &images[index];
    let offset = address - image.base;
    if offset < image.size {
        Some((index, offset))
    } else {
        None
    }
}

/// Sort images by base for `image_containing7`, refusing
/// overlapping load ranges.
pub fn sort_images7(mut images: Vec<CacheImage7>) -> Result<Vec<CacheImage7>, String> {
    images.sort_by_key(|img| img.base);
    for pair in images.windows(2) {
        let end = pair[0].base.saturating_add(pair[0].size);
        if end > pair[1].base {
            return Err(format!(
                "cache images {} and {} overlap",
                pair[0].path, pair[1].path
            ));
        }
    }
    Ok(images)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(path: &str, uuid_byte: u8, base: u64, size: u64) -> CacheImage7 {
        CacheImage7 {
            path: path.into(),
            uuid: [uuid_byte; 16],
            base,
            size,
        }
    }

    fn index() -> InstallNameIndex7 {
        InstallNameIndex7::new(vec![
            image("/usr/lib/libSystem.B.dylib", 1, 0x1000, 0x4000),
            image(
                "/System/Library/Frameworks/UIKit.framework/UIKit",
                2,
                0x5000,
                0x8000,
            ),
            image(
                "/System/Library/PrivateFrameworks/UIKit.framework/UIKit",
                3,
                0xd000,
                0x2000,
            ),
            image("/usr/lib/libobjc.A.dylib", 4, 0xf000, 0x1000),
        ])
    }

    #[test]
    fn exact_path_wins() {
        let idx = index();
        assert_eq!(
            idx.lookup7("/usr/lib/libSystem.B.dylib"),
            InstallLookup7::Exact(0)
        );
        // Exact beats the ambiguous leaf.
        assert_eq!(
            idx.lookup7("/System/Library/Frameworks/UIKit.framework/UIKit"),
            InstallLookup7::Exact(1)
        );
    }

    #[test]
    fn unique_leaf_matches() {
        let idx = index();
        assert_eq!(idx.lookup7("libobjc.A.dylib"), InstallLookup7::Leaf(3));
        assert_eq!(
            idx.lookup7("@rpath/libobjc.A.dylib"),
            InstallLookup7::Leaf(3)
        );
    }

    #[test]
    fn shared_leaf_is_ambiguous() {
        let idx = index();
        assert_eq!(
            idx.lookup7("UIKit"),
            InstallLookup7::Ambiguous(vec![1, 2])
        );
        assert_eq!(idx.ambiguous_leaves7(), vec!["UIKit".to_string()]);
        assert_eq!(idx.lookup7("libMissing.dylib"), InstallLookup7::Missing);
    }

    #[test]
    fn uuid_lookup_and_duplicates() {
        let idx = index();
        assert_eq!(idx.by_uuid7(&[2u8; 16]), vec![1]);
        assert!(idx.by_uuid7(&[9u8; 16]).is_empty());
        let dup = InstallNameIndex7::new(vec![
            image("/a/libX.dylib", 7, 0x1000, 0x100),
            image("/b/libX.dylib", 7, 0x2000, 0x100),
        ]);
        assert_eq!(dup.by_uuid7(&[7u8; 16]), vec![0, 1]);
    }

    #[test]
    fn image_containing_binary_search() {
        let images = sort_images7(vec![
            image("/c", 3, 0xd000, 0x2000),
            image("/a", 1, 0x1000, 0x4000),
            image("/b", 2, 0x5000, 0x8000),
        ])
        .unwrap();
        assert_eq!(image_containing7(&images, 0x1000), Some((0, 0)));
        assert_eq!(image_containing7(&images, 0x4fff), Some((0, 0x3fff)));
        assert_eq!(image_containing7(&images, 0x5000), Some((1, 0)));
        assert_eq!(image_containing7(&images, 0xefff), Some((2, 0x1fff)));
        // Past the last image and before the first: gaps.
        assert_eq!(image_containing7(&images, 0xf000), None);
        assert_eq!(image_containing7(&images, 0x0fff), None);
        assert_eq!(image_containing7(&[], 0x1000), None);
    }

    #[test]
    fn overlapping_images_refused() {
        let err = sort_images7(vec![
            image("/a", 1, 0x1000, 0x4000),
            image("/b", 2, 0x4000, 0x1000),
        ])
        .unwrap_err();
        assert!(err.contains("/a") && err.contains("/b"));
        // Adjacent ranges are fine.
        assert!(sort_images7(vec![
            image("/a", 1, 0x1000, 0x4000),
            image("/b", 2, 0x5000, 0x1000),
        ])
        .is_ok());
    }
}
