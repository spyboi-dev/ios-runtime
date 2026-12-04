//! Photos round 11: burst selection heuristics.
//!
//! A burst is a run of frames of the same moment, and
//! Photos picks a key photo from it, favorites the
//! strongest frames, and suggests deleting the blurry
//! near-duplicates. `select_burst11` makes those picks
//! from per-frame quality metrics: a weighted score
//! over sharpness, exposure, and face quality with a
//! motion-blur penalty; the highest score becomes the
//! key photo; near-duplicates are frames close in time
//! whose perceptual hashes are close in Hamming
//! distance, and within a duplicate cluster only the
//! best frame is protected — weaker duplicates below
//! the quality floor are suggested for deletion, while
//! a below-floor frame that is the only shot of its
//! moment is always kept. The key photo is never
//! suggested for deletion, and a burst never deletes
//! itself empty.
//!
//! `burst_groups11` finds bursts in a flat asset list
//! by creation-time proximity, and
//! `apply_burst_selection11` writes the selection back
//! onto real `PHAsset`s: favorites are marked, and the
//! delete suggestions are reported for the caller to
//! route through a change request.

use crate::{MediaType, PHAsset};

/// One burst frame with its quality metrics. Scores
/// are 0..=1; motion blur is a penalty input (higher
/// is worse), the rest are quality inputs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BurstFrame11 {
    pub asset_id: u64,
    /// Seconds since 1970.
    pub timestamp: f64,
    pub sharpness: f64,
    pub exposure: f64,
    /// Face quality (eyes open, in focus); 0 when the
    /// frame has no faces.
    pub face_score: f64,
    pub motion_blur: f64,
    pub perceptual_hash: u64,
}

impl BurstFrame11 {
    pub fn new11(asset_id: u64, timestamp: f64, perceptual_hash: u64) -> Self {
        Self {
            asset_id,
            timestamp,
            sharpness: 0.0,
            exposure: 0.0,
            face_score: 0.0,
            motion_blur: 0.0,
            perceptual_hash,
        }
    }

    pub fn metrics11(
        mut self,
        sharpness: f64,
        exposure: f64,
        face_score: f64,
        motion_blur: f64,
    ) -> Self {
        self.sharpness = sharpness.clamp(0.0, 1.0);
        self.exposure = exposure.clamp(0.0, 1.0);
        self.face_score = face_score.clamp(0.0, 1.0);
        self.motion_blur = motion_blur.clamp(0.0, 1.0);
        self
    }
}

/// Selection knobs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BurstPolicy11 {
    pub sharpness_weight: f64,
    pub exposure_weight: f64,
    pub face_weight: f64,
    /// Subtracted per unit of motion blur.
    pub blur_penalty: f64,
    /// Score at or above which a frame is favorited.
    pub favorite_threshold: f64,
    /// Duplicate frames scoring below this are
    /// suggested for deletion.
    pub delete_floor: f64,
    /// Most favorites one burst may mark (the key
    /// photo counts as one).
    pub max_favorites: usize,
    /// Perceptual-hash Hamming distance at or below
    /// which two frames count as duplicates.
    pub duplicate_hamming_max: u32,
    /// Frames further apart than this (seconds) are
    /// never duplicates of each other.
    pub duplicate_window_secs: f64,
}

impl BurstPolicy11 {
    pub fn standard11() -> Self {
        Self {
            sharpness_weight: 0.45,
            exposure_weight: 0.25,
            face_weight: 0.30,
            blur_penalty: 0.35,
            favorite_threshold: 0.75,
            delete_floor: 0.35,
            max_favorites: 3,
            duplicate_hamming_max: 6,
            duplicate_window_secs: 2.0,
        }
    }
}

impl Default for BurstPolicy11 {
    fn default() -> Self {
        Self::standard11()
    }
}

/// The quality score of one frame, 0..=1.
pub fn score_frame11(frame: &BurstFrame11, policy: &BurstPolicy11) -> f64 {
    let weights = policy.sharpness_weight + policy.exposure_weight + policy.face_weight;
    let weighted = if weights > 0.0 {
        (policy.sharpness_weight * frame.sharpness
            + policy.exposure_weight * frame.exposure
            + policy.face_weight * frame.face_score)
            / weights
    } else {
        0.0
    };
    (weighted - policy.blur_penalty * frame.motion_blur).clamp(0.0, 1.0)
}

/// Hamming distance between two perceptual hashes.
pub fn hamming11(a: u64, b: u64) -> u32 {
    (a ^ b).count_ones()
}

/// The picks for one burst.
#[derive(Debug, Clone, PartialEq)]
pub struct BurstSelection11 {
    /// The frame Photos shows for the burst.
    pub key_photo: Option<u64>,
    /// Favorited frames, key photo first, then by
    /// score.
    pub favorites: Vec<u64>,
    /// Frames kept, in timestamp order.
    pub keep: Vec<u64>,
    /// Frames suggested for deletion, in timestamp
    /// order.
    pub delete_suggested: Vec<u64>,
    /// Every frame's score, in timestamp order.
    pub scores: Vec<(u64, f64)>,
}

/// Pick the key photo, favorites, and delete
/// suggestions for one burst.
pub fn select_burst11(frames: &[BurstFrame11], policy: &BurstPolicy11) -> BurstSelection11 {
    let mut ordered: Vec<&BurstFrame11> = frames.iter().collect();
    ordered.sort_by(|a, b| {
        a.timestamp
            .partial_cmp(&b.timestamp)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.asset_id.cmp(&b.asset_id))
    });
    let scores: Vec<(u64, f64)> = ordered
        .iter()
        .map(|f| (f.asset_id, score_frame11(f, policy)))
        .collect();
    if ordered.is_empty() {
        return BurstSelection11 {
            key_photo: None,
            favorites: Vec::new(),
            keep: Vec::new(),
            delete_suggested: Vec::new(),
            scores,
        };
    }

    // Key photo: highest score, earliest on ties.
    let mut key_index = 0usize;
    for (i, (_, score)) in scores.iter().enumerate() {
        if *score > scores[key_index].1 {
            key_index = i;
        }
    }
    let key_photo = ordered[key_index].asset_id;

    // Duplicate clusters: union-find over consecutive
    // frames that are close in time and hash.
    let n = ordered.len();
    let mut parent: Vec<usize> = (0..n).collect();
    fn find11(parent: &mut [usize], mut x: usize) -> usize {
        while parent[x] != x {
            parent[x] = parent[parent[x]];
            x = parent[x];
        }
        x
    }
    for i in 1..n {
        let (a, b) = (ordered[i - 1], ordered[i]);
        if b.timestamp - a.timestamp <= policy.duplicate_window_secs
            && hamming11(a.perceptual_hash, b.perceptual_hash) <= policy.duplicate_hamming_max
        {
            let (ra, rb) = (find11(&mut parent, i - 1), find11(&mut parent, i));
            if ra != rb {
                parent[rb] = ra;
            }
        }
    }
    // Best frame per cluster (highest score, earliest
    // on ties).
    let mut cluster_best: Vec<(usize, usize)> = Vec::new(); // (root, best index)
    for i in 0..n {
        let root = find11(&mut parent, i);
        match cluster_best.iter_mut().find(|(r, _)| *r == root) {
            Some((_, best)) => {
                if scores[i].1 > scores[*best].1 {
                    *best = i;
                }
            }
            None => cluster_best.push((root, i)),
        }
    }
    let protected: Vec<usize> = cluster_best.iter().map(|(_, best)| *best).collect();

    let mut keep = Vec::new();
    let mut delete_suggested = Vec::new();
    for (i, frame) in ordered.iter().enumerate() {
        let is_cluster_best = protected.contains(&i);
        let below_floor = scores[i].1 < policy.delete_floor;
        if !is_cluster_best && below_floor && frame.asset_id != key_photo {
            delete_suggested.push(frame.asset_id);
        } else {
            keep.push(frame.asset_id);
        }
    }
    // A burst never deletes itself empty: the key photo
    // is always kept, which the rule above guarantees,
    // but guard the degenerate all-below-floor burst
    // where the key photo is a cluster best anyway.
    if keep.is_empty() {
        keep.push(key_photo);
        delete_suggested.retain(|id| *id != key_photo);
    }

    // Favorites: the key photo first, then the best
    // remaining kept frames at or above the threshold.
    let mut favorites = vec![key_photo];
    let mut rest: Vec<(u64, f64)> = scores
        .iter()
        .filter(|(id, score)| {
            *id != key_photo && *score >= policy.favorite_threshold && keep.contains(id)
        })
        .cloned()
        .collect();
    rest.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    for (id, _) in rest {
        if favorites.len() >= policy.max_favorites {
            break;
        }
        favorites.push(id);
    }

    BurstSelection11 {
        key_photo: Some(key_photo),
        favorites,
        keep,
        delete_suggested,
        scores,
    }
}

/// Group image assets into bursts by creation-time
/// proximity: consecutive images no more than
/// `gap_secs` apart form one burst. Singletons are
/// returned as one-asset groups. Groups and their
/// members are in creation order.
pub fn burst_groups11(assets: &[PHAsset], gap_secs: f64) -> Vec<Vec<u64>> {
    let mut images: Vec<&PHAsset> = assets
        .iter()
        .filter(|a| a.media_type == MediaType::Image)
        .collect();
    images.sort_by(|a, b| {
        a.creation_date
            .partial_cmp(&b.creation_date)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.id.cmp(&b.id))
    });
    let mut groups: Vec<Vec<u64>> = Vec::new();
    let mut last_time: Option<f64> = None;
    for asset in images {
        let joins = last_time.map_or(false, |t| asset.creation_date - t <= gap_secs);
        if joins {
            groups.last_mut().unwrap().push(asset.id);
        } else {
            groups.push(vec![asset.id]);
        }
        last_time = Some(asset.creation_date);
    }
    groups
}

/// What applying a selection changed.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BurstApplyReport11 {
    /// Assets newly marked favorite.
    pub favorited: Vec<u64>,
    /// Assets the selection suggests deleting (not
    /// deleted here; deletion goes through a change
    /// request).
    pub delete_suggested: Vec<u64>,
    /// Selection ids with no matching asset.
    pub unknown: Vec<u64>,
}

/// Mark the selection's favorites on the matching
/// assets and report the delete suggestions.
pub fn apply_burst_selection11(
    assets: &mut [PHAsset],
    selection: &BurstSelection11,
) -> BurstApplyReport11 {
    let mut report = BurstApplyReport11::default();
    for id in &selection.favorites {
        match assets.iter_mut().find(|a| a.id == *id) {
            Some(asset) => {
                if !asset.is_favorite {
                    asset.is_favorite = true;
                    report.favorited.push(*id);
                }
            }
            None => report.unknown.push(*id),
        }
    }
    for id in &selection.delete_suggested {
        if assets.iter().any(|a| a.id == *id) {
            report.delete_suggested.push(*id);
        } else {
            report.unknown.push(*id);
        }
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MediaSubtype, UIImage};

    fn frame11(id: u64, t: f64, hash: u64, sharp: f64, blur: f64) -> BurstFrame11 {
        BurstFrame11::new11(id, t, hash).metrics11(sharp, 0.9, 0.9, blur)
    }

    #[test]
    fn score_weights_quality_and_penalizes_blur() {
        let policy = BurstPolicy11::standard11();
        let clean = frame11(1, 0.0, 0, 1.0, 0.0);
        assert!((score_frame11(&clean, &policy) - 0.945).abs() < 1e-9);
        let blurred = frame11(2, 0.0, 0, 1.0, 1.0);
        assert!((score_frame11(&blurred, &policy) - 0.595).abs() < 1e-9);
        let poor = BurstFrame11::new11(3, 0.0, 0).metrics11(0.0, 0.0, 0.0, 1.0);
        assert_eq!(score_frame11(&poor, &policy), 0.0);
        // Metrics clamp into range at construction.
        let clamped = BurstFrame11::new11(4, 0.0, 0).metrics11(2.0, -1.0, 0.5, 9.0);
        assert_eq!(clamped.sharpness, 1.0);
        assert_eq!(clamped.exposure, 0.0);
        assert_eq!(clamped.motion_blur, 1.0);
    }

    #[test]
    fn key_photo_is_the_sharpest_frame() {
        let frames = vec![
            frame11(1, 100.0, 0b1010, 0.6, 0.2),
            frame11(2, 100.3, 0b1011, 0.95, 0.0),
            frame11(3, 100.6, 0b1000, 0.7, 0.1),
        ];
        let selection = select_burst11(&frames, &BurstPolicy11::standard11());
        assert_eq!(selection.key_photo, Some(2));
        assert_eq!(selection.favorites[0], 2);
        assert_eq!(selection.scores.len(), 3);
    }

    #[test]
    fn blurry_duplicates_are_suggested_for_deletion() {
        // Four near-identical frames; two are blurry.
        let frames = vec![
            frame11(1, 100.0, 0xAAAA, 0.9, 0.0),
            frame11(2, 100.2, 0xAAAB, 0.1, 0.9),
            frame11(3, 100.4, 0xAAA9, 0.85, 0.1),
            frame11(4, 100.6, 0xAAAA, 0.05, 1.0),
        ];
        let selection = select_burst11(&frames, &BurstPolicy11::standard11());
        assert_eq!(selection.key_photo, Some(1));
        assert_eq!(selection.delete_suggested, [2, 4]);
        assert_eq!(selection.keep, [1, 3]);
    }

    #[test]
    fn sole_frame_of_a_moment_is_never_deleted() {
        // A blurry frame far in time and hash from the
        // rest is the only shot of its moment: kept.
        let frames = vec![
            frame11(1, 100.0, 0x0000, 0.9, 0.0),
            frame11(2, 100.2, 0x0001, 0.85, 0.0),
            frame11(3, 130.0, 0xFFFF_FFFF, 0.05, 1.0),
        ];
        let selection = select_burst11(&frames, &BurstPolicy11::standard11());
        assert!(selection.delete_suggested.is_empty());
        assert_eq!(selection.keep, [1, 2, 3]);
    }

    #[test]
    fn favorites_cap_and_threshold() {
        let frames: Vec<BurstFrame11> = (0..6u64)
            .map(|i| {
                frame11(
                    i + 1,
                    100.0 + i as f64 * 0.3,
                    0x1000 + i * 0x111,
                    0.95 - i as f64 * 0.02,
                    0.0,
                )
            })
            .collect();
        let selection = select_burst11(&frames, &BurstPolicy11::standard11());
        assert_eq!(selection.favorites.len(), 3, "capped at max_favorites");
        assert_eq!(selection.favorites[0], 1);
        // A burst of weak frames favorites only the key.
        let weak = vec![
            frame11(1, 0.0, 0x1, 0.3, 0.4),
            frame11(2, 0.3, 0x3, 0.2, 0.5),
        ];
        let selection = select_burst11(&weak, &BurstPolicy11::standard11());
        assert_eq!(selection.favorites, [1]);
    }

    #[test]
    fn empty_and_single_frame_bursts() {
        let empty = select_burst11(&[], &BurstPolicy11::standard11());
        assert_eq!(empty.key_photo, None);
        assert!(empty.keep.is_empty());
        let single = select_burst11(
            &[frame11(9, 5.0, 0x42, 0.1, 1.0)],
            &BurstPolicy11::standard11(),
        );
        assert_eq!(single.key_photo, Some(9));
        assert_eq!(single.keep, [9]);
        assert!(single.delete_suggested.is_empty());
    }

    #[test]
    fn hamming_distance_counts_bits() {
        assert_eq!(hamming11(0, 0), 0);
        assert_eq!(hamming11(0b1010, 0b1001), 2);
        assert_eq!(hamming11(u64::MAX, 0), 64);
    }

    fn asset11(id: u64, creation_date: f64, media_type: MediaType) -> PHAsset {
        PHAsset {
            id,
            media_type,
            media_subtype: MediaSubtype::None,
            width: 4,
            height: 4,
            creation_date,
            image: Some(UIImage::new(1, 1, vec![0, 0, 0, 255]).unwrap()),
            is_favorite: false,
            is_hidden: false,
        }
    }

    #[test]
    fn burst_groups_by_time_proximity() {
        let assets = vec![
            asset11(3, 100.6, MediaType::Image),
            asset11(1, 100.0, MediaType::Image),
            asset11(2, 100.3, MediaType::Image),
            asset11(4, 140.0, MediaType::Image),
            asset11(5, 100.4, MediaType::Video),
            asset11(6, 200.0, MediaType::Image),
        ];
        let groups = burst_groups11(&assets, 2.0);
        assert_eq!(groups, [vec![1, 2, 3], vec![4], vec![6]]);
    }

    #[test]
    fn apply_selection_marks_favorites() {
        let frames = vec![
            frame11(1, 100.0, 0xAAAA, 0.9, 0.0),
            frame11(2, 100.2, 0xAAAB, 0.1, 0.9),
        ];
        let selection = select_burst11(&frames, &BurstPolicy11::standard11());
        let mut assets = vec![
            asset11(1, 100.0, MediaType::Image),
            asset11(2, 100.2, MediaType::Image),
        ];
        let report = apply_burst_selection11(&mut assets, &selection);
        assert_eq!(report.favorited, [1]);
        assert!(assets[0].is_favorite);
        assert!(!assets[1].is_favorite);
        assert_eq!(report.delete_suggested, [2]);
        // Applying again favorites nothing new.
        let report = apply_burst_selection11(&mut assets, &selection);
        assert!(report.favorited.is_empty());
        // Unknown ids are reported, not panicked on.
        let mut selection = selection.clone();
        selection.favorites.push(999);
        let report = apply_burst_selection11(&mut assets, &selection);
        assert_eq!(report.unknown, [999]);
    }
}
