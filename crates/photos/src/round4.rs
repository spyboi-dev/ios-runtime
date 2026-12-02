//! Photos round 4: change diffing the way
//! `PHFetchResultChangeDetails` reports it.
//!
//! A snapshot is a list of asset fingerprints: identity,
//! media type and subtype, dimensions, creation date,
//! favorite/hidden flags, and a content hash of the image
//! pixels. Diffing two snapshots yields the insert, remove,
//! and change sets a collection view would apply, with the
//! changed assets broken down by which fields moved.
//! Reordering is reported separately from insertion shifts:
//! an asset counts as moved only when it falls out of the
//! longest common subsequence of the two orderings, so
//! inserting an asset at the front does not "move" every
//! asset behind it.
//!
//! The accumulator coalesces a stream of `PHChange` events
//! into one net change: an asset inserted and later removed
//! cancels out, a removed-then-reinserted asset reads as
//! changed, and change marks on assets that end up inserted
//! or removed are absorbed. The three buckets stay
//! disjoint, in first-occurrence order.

use crate::observers::PHChange;
use crate::{MediaSubtype, MediaType, PHAsset, PHPhotoLibrary, PhotoError};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// The diffable state of one asset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetFingerprint4 {
    pub id: u64,
    pub media_type: MediaType,
    pub media_subtype: MediaSubtype,
    pub width: u32,
    pub height: u32,
    /// Creation date as raw f64 bits, so fingerprints
    /// compare exactly.
    pub creation_date_bits: u64,
    pub is_favorite: bool,
    pub is_hidden: bool,
    /// FNV-1a over the image pixels; 0 when the asset has
    /// no image attached.
    pub image_checksum: u64,
}

impl AssetFingerprint4 {
    pub fn of(asset: &PHAsset) -> Self {
        Self {
            id: asset.id,
            media_type: asset.media_type,
            media_subtype: asset.media_subtype,
            width: asset.width,
            height: asset.height,
            creation_date_bits: asset.creation_date.to_bits(),
            is_favorite: asset.is_favorite,
            is_hidden: asset.is_hidden,
            image_checksum: asset
                .image
                .as_ref()
                .map(|image| fnv1a(&image.pixels))
                .unwrap_or(0),
        }
    }
}

/// Snapshot the library's current assets, in fetch order.
pub fn snapshot4(library: &PHPhotoLibrary) -> Result<Vec<AssetFingerprint4>, PhotoError> {
    Ok(library
        .fetch_assets()?
        .into_iter()
        .map(AssetFingerprint4::of)
        .collect())
}

/// One field that differs between two fingerprints of the
/// same asset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssetFieldChange4 {
    MediaType,
    MediaSubtype,
    Dimensions,
    CreationDate,
    Favorite,
    Hidden,
    ImageContent,
}

/// One asset present in both snapshots with differing
/// fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetChange4 {
    pub id: u64,
    pub fields: Vec<AssetFieldChange4>,
}

/// The full diff between two snapshots.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SnapshotDiff4 {
    /// Ids only in the after snapshot, in after order.
    pub inserted: Vec<u64>,
    /// Ids only in the before snapshot, in before order.
    pub removed: Vec<u64>,
    /// Ids in both with at least one differing field, in
    /// after order.
    pub changed: Vec<AssetChange4>,
    /// Ids in both whose relative order changed (outside
    /// the longest common subsequence), in after order.
    pub moved: Vec<u64>,
    /// Ids in both, unchanged and unmoved.
    pub unchanged: usize,
}

impl SnapshotDiff4 {
    pub fn is_empty(&self) -> bool {
        self.inserted.is_empty()
            && self.removed.is_empty()
            && self.changed.is_empty()
            && self.moved.is_empty()
    }

    /// Insert + remove + change counts: the number of
    /// assets a UI would touch.
    pub fn touched(&self) -> usize {
        self.inserted.len() + self.removed.len() + self.changed.len()
    }

    /// The diff as a `PHChange` for observer consumers.
    pub fn to_change(&self) -> PHChange {
        PHChange {
            inserted: self.inserted.clone(),
            removed: self.removed.clone(),
            changed: self.changed.iter().map(|c| c.id).collect(),
        }
    }
}

fn field_changes(before: &AssetFingerprint4, after: &AssetFingerprint4) -> Vec<AssetFieldChange4> {
    let mut fields = Vec::new();
    if before.media_type != after.media_type {
        fields.push(AssetFieldChange4::MediaType);
    }
    if before.media_subtype != after.media_subtype {
        fields.push(AssetFieldChange4::MediaSubtype);
    }
    if before.width != after.width || before.height != after.height {
        fields.push(AssetFieldChange4::Dimensions);
    }
    if before.creation_date_bits != after.creation_date_bits {
        fields.push(AssetFieldChange4::CreationDate);
    }
    if before.is_favorite != after.is_favorite {
        fields.push(AssetFieldChange4::Favorite);
    }
    if before.is_hidden != after.is_hidden {
        fields.push(AssetFieldChange4::Hidden);
    }
    if before.image_checksum != after.image_checksum {
        fields.push(AssetFieldChange4::ImageContent);
    }
    fields
}

/// The ids of `common_after` that are NOT in the longest
/// common subsequence against `common_before`: the assets
/// that actually moved.
fn moved_ids(common_before: &[u64], common_after: &[u64]) -> Vec<u64> {
    let n = common_before.len();
    let m = common_after.len();
    if n == 0 || m == 0 {
        return Vec::new();
    }
    // DP table of LCS lengths.
    let mut dp = vec![vec![0usize; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i][j] = if common_before[i] == common_after[j] {
                dp[i + 1][j + 1] + 1
            } else {
                dp[i + 1][j].max(dp[i][j + 1])
            };
        }
    }
    let mut in_lcs = vec![false; m];
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        if common_before[i] == common_after[j] {
            in_lcs[j] = true;
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    common_after
        .iter()
        .zip(in_lcs)
        .filter(|(_, kept)| !kept)
        .map(|(id, _)| *id)
        .collect()
}

/// Diff two snapshots.
pub fn diff_snapshots4(
    before: &[AssetFingerprint4],
    after: &[AssetFingerprint4],
) -> SnapshotDiff4 {
    let before_by_id: HashMap<u64, &AssetFingerprint4> =
        before.iter().map(|f| (f.id, f)).collect();
    let after_ids: std::collections::HashSet<u64> = after.iter().map(|f| f.id).collect();

    let mut diff = SnapshotDiff4::default();
    for fingerprint in before {
        if !after_ids.contains(&fingerprint.id) {
            diff.removed.push(fingerprint.id);
        }
    }
    let mut common_before: Vec<u64> = Vec::new();
    let mut common_after: Vec<u64> = Vec::new();
    for fingerprint in before {
        if after_ids.contains(&fingerprint.id) {
            common_before.push(fingerprint.id);
        }
    }
    for fingerprint in after {
        match before_by_id.get(&fingerprint.id) {
            None => diff.inserted.push(fingerprint.id),
            Some(previous) => {
                common_after.push(fingerprint.id);
                let fields = field_changes(previous, fingerprint);
                if !fields.is_empty() {
                    diff.changed.push(AssetChange4 {
                        id: fingerprint.id,
                        fields,
                    });
                }
            }
        }
    }
    diff.moved = moved_ids(&common_before, &common_after);
    let changed_ids: std::collections::HashSet<u64> =
        diff.changed.iter().map(|c| c.id).collect();
    diff.unchanged = common_after
        .iter()
        .filter(|id| !changed_ids.contains(id) && !diff.moved.contains(id))
        .count();
    diff
}

/// Diff the library against an earlier snapshot.
pub fn diff_library4(
    library: &PHPhotoLibrary,
    before: &[AssetFingerprint4],
) -> Result<SnapshotDiff4, PhotoError> {
    Ok(diff_snapshots4(before, &snapshot4(library)?))
}

// ---------------------------------------------------------------------
// Change coalescing
// ---------------------------------------------------------------------

/// Coalesces a stream of `PHChange` events into the net
/// change between the first event's before-state and the
/// last event's after-state.
#[derive(Debug, Default)]
pub struct ChangeAccumulator4 {
    inserted: Vec<u64>,
    removed: Vec<u64>,
    changed: Vec<u64>,
    events_seen: usize,
}

impl ChangeAccumulator4 {
    pub fn new() -> Self {
        Self::default()
    }

    fn bucket_of(&self, id: u64) -> Option<Bucket> {
        if self.inserted.contains(&id) {
            Some(Bucket::Inserted)
        } else if self.removed.contains(&id) {
            Some(Bucket::Removed)
        } else if self.changed.contains(&id) {
            Some(Bucket::Changed)
        } else {
            None
        }
    }

    fn take_out(&mut self, id: u64) {
        self.inserted.retain(|x| *x != id);
        self.removed.retain(|x| *x != id);
        self.changed.retain(|x| *x != id);
    }

    /// Fold one event in. Within an event, removals apply
    /// first, then insertions, then changes, matching how
    /// a batch update reads.
    pub fn apply(&mut self, change: &PHChange) {
        self.events_seen += 1;
        for id in &change.removed {
            match self.bucket_of(*id) {
                // Inserted then removed: cancels out.
                Some(Bucket::Inserted) => self.take_out(*id),
                Some(Bucket::Changed) => {
                    self.take_out(*id);
                    self.removed.push(*id);
                }
                Some(Bucket::Removed) | None => {
                    if self.bucket_of(*id).is_none() {
                        self.removed.push(*id);
                    }
                }
            }
        }
        for id in &change.inserted {
            match self.bucket_of(*id) {
                // Removed then reinserted: net effect is a
                // change (the asset exists on both sides).
                Some(Bucket::Removed) => {
                    self.take_out(*id);
                    self.changed.push(*id);
                }
                Some(Bucket::Inserted) => {}
                Some(Bucket::Changed) => {
                    self.take_out(*id);
                    self.inserted.push(*id);
                }
                None => self.inserted.push(*id),
            }
        }
        for id in &change.changed {
            match self.bucket_of(*id) {
                // A change mark on an asset that ends up
                // inserted or removed is absorbed by that
                // bucket.
                Some(Bucket::Inserted) | Some(Bucket::Removed) | Some(Bucket::Changed) => {}
                None => self.changed.push(*id),
            }
        }
    }

    /// The net change so far.
    pub fn net_change(&self) -> PHChange {
        PHChange {
            inserted: self.inserted.clone(),
            removed: self.removed.clone(),
            changed: self.changed.clone(),
        }
    }

    pub fn events_seen(&self) -> usize {
        self.events_seen
    }

    pub fn is_empty(&self) -> bool {
        self.inserted.is_empty() && self.removed.is_empty() && self.changed.is_empty()
    }

    pub fn reset(&mut self) {
        self.inserted.clear();
        self.removed.clear();
        self.changed.clear();
        self.events_seen = 0;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Bucket {
    Inserted,
    Removed,
    Changed,
}

/// An observer closure that feeds every change into a
/// shared accumulator, for `register_change_observer`.
pub fn accumulating_observer4(
    accumulator: Rc<RefCell<ChangeAccumulator4>>,
) -> Box<dyn FnMut(&PHChange)> {
    Box::new(move |change: &PHChange| {
        accumulator.borrow_mut().apply(change);
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{UIImage, PHPhotoLibrary};

    fn library_with(count: usize) -> (PHPhotoLibrary, Vec<u64>) {
        let mut library = PHPhotoLibrary::new();
        library.request_authorization();
        let mut ids = Vec::new();
        for i in 0..count {
            let id = library
                .save_image(UIImage {
                    width: 2,
                    height: 2,
                    pixels: vec![i as u8; 16],
                })
                .unwrap();
            ids.push(id);
        }
        (library, ids)
    }

    #[test]
    fn diff_reports_insert_remove_change_and_moves() {
        let (mut library, ids) = library_with(5);
        let before = snapshot4(&library).unwrap();
        // Favorite the second, delete the fourth, add one.
        library
            .apply_asset_change(
                &crate::requests::PHAssetChangeRequest::new(ids[1]).set_favorite(true),
            )
            .unwrap();
        library.delete_asset(ids[3]).unwrap();
        let new_id = library
            .save_image(UIImage {
                width: 4,
                height: 1,
                pixels: vec![9; 16],
            })
            .unwrap();
        let diff = diff_library4(&library, &before).unwrap();
        assert_eq!(diff.inserted, vec![new_id]);
        assert_eq!(diff.removed, vec![ids[3]]);
        assert_eq!(
            diff.changed,
            vec![AssetChange4 {
                id: ids[1],
                fields: vec![AssetFieldChange4::Favorite]
            }]
        );
        // Deleting from the middle shifts nothing relative.
        assert!(diff.moved.is_empty());
        assert_eq!(diff.unchanged, 3);
        assert_eq!(diff.touched(), 3);
        let change = diff.to_change();
        assert_eq!(change.inserted, vec![new_id]);
        assert_eq!(change.changed, vec![ids[1]]);
    }

    #[test]
    fn insertion_at_front_is_not_a_move_but_reorder_is() {
        let fingerprint = |id: u64| AssetFingerprint4 {
            id,
            media_type: MediaType::Image,
            media_subtype: MediaSubtype::None,
            width: 1,
            height: 1,
            creation_date_bits: 0,
            is_favorite: false,
            is_hidden: false,
            image_checksum: id,
        };
        let before: Vec<_> = [1, 2, 3, 4].iter().map(|id| fingerprint(*id)).collect();
        let after: Vec<_> = [9, 1, 2, 3, 4].iter().map(|id| fingerprint(*id)).collect();
        let diff = diff_snapshots4(&before, &after);
        assert_eq!(diff.inserted, vec![9]);
        assert!(diff.moved.is_empty());
        assert_eq!(diff.unchanged, 4);

        let reordered: Vec<_> = [1, 4, 2, 3].iter().map(|id| fingerprint(*id)).collect();
        let diff = diff_snapshots4(&before, &reordered);
        assert_eq!(diff.moved, vec![4]);
        assert_eq!(diff.unchanged, 3);
        assert!(!diff.is_empty());
    }

    #[test]
    fn field_changes_are_named() {
        let base = AssetFingerprint4 {
            id: 7,
            media_type: MediaType::Image,
            media_subtype: MediaSubtype::None,
            width: 10,
            height: 10,
            creation_date_bits: 5,
            is_favorite: false,
            is_hidden: false,
            image_checksum: 100,
        };
        let mut after = base.clone();
        after.width = 20;
        after.is_hidden = true;
        after.image_checksum = 200;
        after.media_subtype = MediaSubtype::PhotoHDR;
        let diff = diff_snapshots4(&[base], &[after]);
        assert_eq!(
            diff.changed[0].fields,
            vec![
                AssetFieldChange4::MediaSubtype,
                AssetFieldChange4::Dimensions,
                AssetFieldChange4::Hidden,
                AssetFieldChange4::ImageContent,
            ]
        );
    }

    #[test]
    fn accumulator_coalesces_to_the_net_change() {
        let mut accumulator = ChangeAccumulator4::new();
        // Insert 1,2; change 3; then remove 1 and change 2;
        // then reinsert 3 after removing it.
        accumulator.apply(&PHChange {
            inserted: vec![1, 2],
            removed: vec![],
            changed: vec![3],
        });
        accumulator.apply(&PHChange {
            inserted: vec![],
            removed: vec![1],
            changed: vec![2],
        });
        accumulator.apply(&PHChange {
            inserted: vec![],
            removed: vec![3],
            changed: vec![],
        });
        accumulator.apply(&PHChange {
            inserted: vec![3],
            removed: vec![],
            changed: vec![],
        });
        let net = accumulator.net_change();
        // 1 cancelled, 2 stays inserted (its change absorbed),
        // 3 removed-then-reinserted reads as changed.
        assert_eq!(net.inserted, vec![2]);
        assert!(net.removed.is_empty());
        assert_eq!(net.changed, vec![3]);
        assert_eq!(accumulator.events_seen(), 4);
        accumulator.reset();
        assert!(accumulator.is_empty());
    }

    #[test]
    fn observer_feeds_the_accumulator() {
        let (mut library, ids) = library_with(2);
        let accumulator = Rc::new(RefCell::new(ChangeAccumulator4::new()));
        library.register_change_observer(accumulating_observer4(accumulator.clone()));
        library
            .save_image(UIImage {
                width: 1,
                height: 1,
                pixels: vec![0; 4],
            })
            .unwrap();
        library.delete_asset(ids[0]).unwrap();
        let net = accumulator.borrow().net_change();
        assert_eq!(net.inserted.len(), 1);
        assert_eq!(net.removed, vec![ids[0]]);
        assert!(accumulator.borrow().events_seen() >= 2);
    }
}
