//! Photos round 7: `PHFetchResultChangeDetails` semantics
//! over fetch results, with incremental batch updates.
//!
//! Round 4 diffs library snapshots into insert/remove/
//! change/move sets. This round turns that diff into the
//! index-based change details a collection view consumes:
//! removed indexes address the before result, inserted
//! and changed indexes address the after result, and
//! moves pair a before index with an after index (only
//! for assets outside the longest common subsequence, so
//! insertion shifts are not moves). `has_incremental_changes`
//! is false when the fetch itself changed (different
//! fetch identity or sort order) or when the incremental
//! operations cannot reconstruct the after result; the
//! caller then reloads everything, as Photos requires.
//! `apply_change_details7` proves the reconstruction, and
//! `batch_operations7` orders the operations the way a
//! batch update applies them: removals descending,
//! insertions ascending, moves, then reloads.
//!
//! `FetchResultTracker7` holds the current result and
//! its fetch-options fingerprint, so an update with the
//! same options yields incremental details and an update
//! with different options yields a reload.

use crate::fetch::PHFetchResult;
use crate::round4::{diff_snapshots4, AssetFingerprint4};
use crate::{PHAsset, PhotoError};
use std::collections::HashSet;

/// One moved asset: `from` indexes the before result,
/// `to` indexes the after result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FetchMove7 {
    pub id: u64,
    pub from: usize,
    pub to: usize,
}

/// Index-based change details between two fetch results.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FetchResultChangeDetails7 {
    pub has_incremental_changes: bool,
    /// Indexes into the before result, ascending.
    pub removed_indexes: Vec<usize>,
    /// Indexes into the after result, ascending.
    pub inserted_indexes: Vec<usize>,
    /// Indexes into the after result, ascending.
    pub changed_indexes: Vec<usize>,
    pub moves: Vec<FetchMove7>,
    pub before_count: usize,
    pub after_count: usize,
}

impl FetchResultChangeDetails7 {
    /// Insert + remove + change + move entries: the
    /// number of index-level operations a UI applies.
    pub fn total_entries7(&self) -> usize {
        self.removed_indexes.len()
            + self.inserted_indexes.len()
            + self.changed_indexes.len()
            + self.moves.len()
    }

    pub fn requires_reload_all7(&self) -> bool {
        !self.has_incremental_changes
    }
}

/// One batch-update operation, in application order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatchOperation7 {
    Remove(usize),
    Insert(usize),
    Move { from: usize, to: usize },
    Reload(usize),
}

/// The operations a batch update applies, in order:
/// removals descending (so indexes stay valid),
/// insertions ascending, moves, then reloads. A
/// non-incremental change yields no operations; the
/// caller reloads everything instead.
pub fn batch_operations7(details: &FetchResultChangeDetails7) -> Vec<BatchOperation7> {
    if !details.has_incremental_changes {
        return Vec::new();
    }
    let mut operations = Vec::new();
    for index in details.removed_indexes.iter().rev() {
        operations.push(BatchOperation7::Remove(*index));
    }
    for index in &details.inserted_indexes {
        operations.push(BatchOperation7::Insert(*index));
    }
    for movement in &details.moves {
        operations.push(BatchOperation7::Move {
            from: movement.from,
            to: movement.to,
        });
    }
    for index in &details.changed_indexes {
        operations.push(BatchOperation7::Reload(*index));
    }
    operations
}

/// Apply incremental details to the before id list,
/// reconstructing the after id list: removals drop out,
/// moved ids leave their before positions, then inserted
/// and moved ids land at their after indexes in ascending
/// order (the unmoved survivors already stand in after
/// order, being a common subsequence). Returns the
/// reconstructed ids; callers compare against the real
/// after list.
pub fn apply_change_details7(
    before_ids: &[u64],
    after_ids: &[u64],
    details: &FetchResultChangeDetails7,
) -> Vec<u64> {
    if !details.has_incremental_changes {
        return after_ids.to_vec();
    }
    let removed: HashSet<usize> = details.removed_indexes.iter().copied().collect();
    let moved_ids: HashSet<u64> = details.moves.iter().map(|m| m.id).collect();
    let mut result: Vec<u64> = before_ids
        .iter()
        .enumerate()
        .filter(|(index, id)| !removed.contains(index) && !moved_ids.contains(id))
        .map(|(_, id)| *id)
        .collect();
    // Landings: inserted ids (read from the after list)
    // and moved ids, merged by after index.
    let mut landings: Vec<(usize, u64)> = details
        .inserted_indexes
        .iter()
        .filter_map(|index| after_ids.get(*index).map(|id| (*index, *id)))
        .collect();
    for movement in &details.moves {
        landings.push((movement.to, movement.id));
    }
    landings.sort_by_key(|(index, _)| *index);
    for (index, id) in landings {
        let at = index.min(result.len());
        result.insert(at, id);
    }
    result
}

/// Compute change details between two fingerprint lists.
/// `same_fetch` is false when the two results come from
/// different fetches or sort orders; the details then
/// carry no incremental operations.
pub fn change_details7(
    before: &[AssetFingerprint4],
    after: &[AssetFingerprint4],
    same_fetch: bool,
) -> FetchResultChangeDetails7 {
    let mut details = FetchResultChangeDetails7 {
        has_incremental_changes: same_fetch,
        before_count: before.len(),
        after_count: after.len(),
        ..FetchResultChangeDetails7::default()
    };
    if !same_fetch {
        return details;
    }
    let before_ids: Vec<u64> = before.iter().map(|f| f.id).collect();
    let after_ids: Vec<u64> = after.iter().map(|f| f.id).collect();
    // Duplicate ids make index arithmetic ambiguous.
    let unique = |ids: &[u64]| ids.iter().collect::<HashSet<_>>().len() == ids.len();
    if !unique(&before_ids) || !unique(&after_ids) {
        details.has_incremental_changes = false;
        return details;
    }
    let diff = diff_snapshots4(before, after);
    let before_index = |id: u64| before_ids.iter().position(|x| *x == id).unwrap();
    let after_index = |id: u64| after_ids.iter().position(|x| *x == id).unwrap();
    details.removed_indexes = diff.removed.iter().map(|id| before_index(*id)).collect();
    details.removed_indexes.sort_unstable();
    details.inserted_indexes = diff.inserted.iter().map(|id| after_index(*id)).collect();
    details.inserted_indexes.sort_unstable();
    details.changed_indexes = diff
        .changed
        .iter()
        .map(|change| after_index(change.id))
        .collect();
    details.changed_indexes.sort_unstable();
    details.moves = diff
        .moved
        .iter()
        .map(|id| FetchMove7 {
            id: *id,
            from: before_index(*id),
            to: after_index(*id),
        })
        .collect();
    details.moves.sort_by_key(|m| m.to);
    // The incremental claim stands only when applying the
    // operations reconstructs the after list exactly.
    if apply_change_details7(&before_ids, &after_ids, &details) != after_ids {
        details.has_incremental_changes = false;
        details.removed_indexes.clear();
        details.inserted_indexes.clear();
        details.changed_indexes.clear();
        details.moves.clear();
    }
    details
}

/// Change details between two fetch results of assets.
pub fn fetch_change_details7(
    before: &PHFetchResult<PHAsset>,
    after: &PHFetchResult<PHAsset>,
    same_fetch: bool,
) -> FetchResultChangeDetails7 {
    let before_fingerprints: Vec<AssetFingerprint4> =
        before.objects().iter().map(AssetFingerprint4::of).collect();
    let after_fingerprints: Vec<AssetFingerprint4> =
        after.objects().iter().map(AssetFingerprint4::of).collect();
    change_details7(&before_fingerprints, &after_fingerprints, same_fetch)
}

/// The fetch-options identity a tracker compares: two
/// fetches with different fingerprints are different
/// fetches, so their change details are not incremental.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchOptionsFingerprint7 {
    pub media_type: Option<String>,
    pub include_hidden: bool,
    pub sort_ascending: bool,
    pub fetch_limit: Option<usize>,
}

impl FetchOptionsFingerprint7 {
    pub fn from_options7(options: &crate::PHFetchOptions) -> Self {
        Self {
            media_type: options.media_type.map(|t| format!("{t:?}")),
            include_hidden: options.include_hidden,
            sort_ascending: options.sort_ascending,
            fetch_limit: options.fetch_limit,
        }
    }
}

/// Holds a fetch result and produces change details for
/// each update, the way a `PHPhotoLibraryChangeObserver`
/// consumer tracks one fetch.
#[derive(Debug, Clone)]
pub struct FetchResultTracker7 {
    current: Vec<AssetFingerprint4>,
    options: FetchOptionsFingerprint7,
    updates: usize,
}

impl FetchResultTracker7 {
    pub fn new(
        result: &PHFetchResult<PHAsset>,
        options: &crate::PHFetchOptions,
    ) -> Self {
        Self {
            current: result.objects().iter().map(AssetFingerprint4::of).collect(),
            options: FetchOptionsFingerprint7::from_options7(options),
            updates: 0,
        }
    }

    pub fn current_ids7(&self) -> Vec<u64> {
        self.current.iter().map(|f| f.id).collect()
    }

    pub fn updates(&self) -> usize {
        self.updates
    }

    /// Fold a new fetch result in: same options yield
    /// incremental details, different options yield a
    /// reload. The tracker always advances to the new
    /// result.
    pub fn update7(
        &mut self,
        result: &PHFetchResult<PHAsset>,
        options: &crate::PHFetchOptions,
    ) -> FetchResultChangeDetails7 {
        let after: Vec<AssetFingerprint4> =
            result.objects().iter().map(AssetFingerprint4::of).collect();
        let same_fetch =
            FetchOptionsFingerprint7::from_options7(options) == self.options;
        let details = change_details7(&self.current, &after, same_fetch);
        self.current = after;
        self.options = FetchOptionsFingerprint7::from_options7(options);
        self.updates += 1;
        details
    }

    /// Update straight from the library with the tracked
    /// options re-applied by the caller.
    pub fn update_from_library7(
        &mut self,
        library: &crate::PHPhotoLibrary,
        options: &crate::PHFetchOptions,
    ) -> Result<FetchResultChangeDetails7, PhotoError> {
        let result = library.fetch_assets_with_options(options)?;
        Ok(self.update7(&result, options))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MediaSubtype, MediaType, PHFetchOptions, PHPhotoLibrary};

    fn fingerprint(id: u64, favorite: bool) -> AssetFingerprint4 {
        AssetFingerprint4 {
            id,
            media_type: MediaType::Image,
            media_subtype: MediaSubtype::None,
            width: 100,
            height: 100,
            creation_date_bits: (id as f64).to_bits(),
            is_favorite: favorite,
            is_hidden: false,
            image_checksum: id * 7,
        }
    }

    fn fingerprints(ids: &[u64]) -> Vec<AssetFingerprint4> {
        ids.iter().map(|id| fingerprint(*id, false)).collect()
    }

    #[test]
    fn details_report_indexes_and_reconstruct() {
        let before = fingerprints(&[1, 2, 3, 4, 5, 6]);
        let mut after = fingerprints(&[2, 3, 7, 4, 1, 6]);
        after[1].is_favorite = true; // id 3 changed
        let details = change_details7(&before, &after, true);
        assert!(details.has_incremental_changes);
        assert_eq!(details.removed_indexes, vec![4]); // id 5
        assert_eq!(details.inserted_indexes, vec![2]); // id 7
        assert_eq!(details.changed_indexes, vec![1]); // id 3
        assert_eq!(
            details.moves,
            vec![FetchMove7 {
                id: 1,
                from: 0,
                to: 4
            }]
        );
        let before_ids: Vec<u64> = before.iter().map(|f| f.id).collect();
        let after_ids: Vec<u64> = after.iter().map(|f| f.id).collect();
        assert_eq!(apply_change_details7(&before_ids, &after_ids, &details), after_ids);
        assert_eq!(details.total_entries7(), 4);
    }

    #[test]
    fn insertion_shifts_are_not_moves() {
        let before = fingerprints(&[1, 2, 3]);
        let after = fingerprints(&[9, 1, 2, 3]);
        let details = change_details7(&before, &after, true);
        assert_eq!(details.inserted_indexes, vec![0]);
        assert!(details.moves.is_empty());
        assert!(details.has_incremental_changes);
    }

    #[test]
    fn different_fetch_requires_reload() {
        let before = fingerprints(&[1, 2, 3]);
        let after = fingerprints(&[3, 2, 1]);
        let details = change_details7(&before, &after, false);
        assert!(!details.has_incremental_changes);
        assert!(details.requires_reload_all7());
        assert_eq!(details.total_entries7(), 0);
        assert!(batch_operations7(&details).is_empty());
        assert_eq!(
            apply_change_details7(&[1, 2, 3], &[3, 2, 1], &details),
            vec![3, 2, 1]
        );
    }

    #[test]
    fn batch_operations_apply_in_safe_order() {
        let before = fingerprints(&[1, 2, 3, 4, 5]);
        let mut after = fingerprints(&[5, 2, 6, 4]);
        after[1].is_hidden = true; // id 2 changed
        let details = change_details7(&before, &after, true);
        let operations = batch_operations7(&details);
        // Removals first, descending.
        let removals: Vec<usize> = operations
            .iter()
            .filter_map(|op| match op {
                BatchOperation7::Remove(i) => Some(*i),
                _ => None,
            })
            .collect();
        assert_eq!(removals, vec![2, 0]);
        let kinds: Vec<&str> = operations
            .iter()
            .map(|op| match op {
                BatchOperation7::Remove(_) => "remove",
                BatchOperation7::Insert(_) => "insert",
                BatchOperation7::Move { .. } => "move",
                BatchOperation7::Reload(_) => "reload",
            })
            .collect();
        let first_insert = kinds.iter().position(|k| *k == "insert").unwrap();
        let first_move = kinds.iter().position(|k| *k == "move").unwrap();
        let first_reload = kinds.iter().position(|k| *k == "reload").unwrap();
        assert!(first_insert < first_move && first_move < first_reload);
    }

    #[test]
    fn tracker_tracks_library_updates() {
        let mut library = PHPhotoLibrary::new();
        library.request_authorization();
        let mut ids = Vec::new();
        for _ in 0..4 {
            ids.push(
                library
                    .save_image(crate::UIImage::solid(2, 2, [255, 0, 0, 255]))
                    .unwrap(),
            );
        }
        let options = PHFetchOptions::new();
        let result = library.fetch_assets_with_options(&options).unwrap();
        let mut tracker = FetchResultTracker7::new(&result, &options);
        assert_eq!(tracker.current_ids7(), ids);

        let new_id = library
            .save_image(crate::UIImage::solid(2, 2, [0, 255, 0, 255]))
            .unwrap();
        let details = tracker.update_from_library7(&library, &options).unwrap();
        assert!(details.has_incremental_changes);
        assert_eq!(details.inserted_indexes.len(), 1);
        assert_eq!(tracker.current_ids7().len(), 5);
        assert!(tracker.current_ids7().contains(&new_id));
        assert_eq!(tracker.updates(), 1);

        // A sort flip is a different fetch: reload.
        let flipped = PHFetchOptions::new().sort_descending();
        let details = tracker.update_from_library7(&library, &flipped).unwrap();
        assert!(!details.has_incremental_changes);
        assert_eq!(details.total_entries7(), 0);
    }

    #[test]
    fn duplicate_ids_force_reload() {
        let before = fingerprints(&[1, 1, 2]);
        let after = fingerprints(&[1, 2]);
        let details = change_details7(&before, &after, true);
        assert!(!details.has_incremental_changes);
    }

    #[test]
    fn empty_to_populated_is_all_insertions() {
        let details = change_details7(&[], &fingerprints(&[1, 2, 3]), true);
        assert!(details.has_incremental_changes);
        assert_eq!(details.inserted_indexes, vec![0, 1, 2]);
        assert_eq!(details.before_count, 0);
        assert_eq!(details.after_count, 3);
    }
}
