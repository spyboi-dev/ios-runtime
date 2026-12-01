//! Photos round 5: library snapshots and change logs, edit
//! sessions with undo, observer delivery counts, combined smart
//! predicates and album groups, shared-album invites, fetch
//! pagination and sort, and creation requests with location.
//!
//! Everything here builds on the existing library: snapshots
//! diff asset ids the library already hands out, edit sessions
//! run `apply_edit` on real pixels, and pagination slices the
//! fetch results the library returns. Location is recorded on
//! the request, since `PHAsset` carries no location field.

use crate::collections::SmartPredicate;
use crate::editing::{apply_edit, EditTransform};
use crate::observers::PHChange;
use crate::{PHAsset, PHPhotoLibrary, PhotoError, UIImage};
use std::collections::HashMap;

// ------------------------------------------------------------ library

/// The library at one moment: asset ids in order, plus counts
/// by media type.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LibrarySnapshot {
    pub asset_ids: Vec<u64>,
    pub image_count: usize,
    pub video_count: usize,
}

impl LibrarySnapshot {
    pub fn take(library: &PHPhotoLibrary) -> Result<Self, PhotoError> {
        let assets = library.fetch_assets()?;
        Ok(Self {
            asset_ids: assets.iter().map(|a| a.id).collect(),
            image_count: assets.iter().filter(|a| a.is_image()).count(),
            video_count: assets.iter().filter(|a| a.is_video()).count(),
        })
    }

    pub fn asset_count(&self) -> usize {
        self.asset_ids.len()
    }

    /// Ids in `other` that this snapshot does not have, and ids
    /// in this snapshot that `other` lost, as (added, removed).
    pub fn diff(&self, other: &LibrarySnapshot) -> (Vec<u64>, Vec<u64>) {
        let added: Vec<u64> = other
            .asset_ids
            .iter()
            .filter(|id| !self.asset_ids.contains(id))
            .copied()
            .collect();
        let removed: Vec<u64> = self
            .asset_ids
            .iter()
            .filter(|id| !other.asset_ids.contains(id))
            .copied()
            .collect();
        (added, removed)
    }
}

/// A log of `PHChange` events: totals of inserted, removed, and
/// changed assets across every change the library reported.
#[derive(Debug, Default)]
pub struct LibraryChangeLog {
    changes: Vec<PHChange>,
}

impl LibraryChangeLog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record(&mut self, change: PHChange) {
        self.changes.push(change);
    }

    pub fn change_count(&self) -> usize {
        self.changes.len()
    }

    pub fn inserted_total(&self) -> usize {
        self.changes.iter().map(|c| c.inserted.len()).sum()
    }

    pub fn removed_total(&self) -> usize {
        self.changes.iter().map(|c| c.removed.len()).sum()
    }

    pub fn changed_total(&self) -> usize {
        self.changes.iter().map(|c| c.changed.len()).sum()
    }
}

// ------------------------------------------------------------ editing

/// An edit session: transforms applied in order, with undo and
/// redo over real pixels. Undo restores the image from before
/// the undone step; redo reapplies it.
#[derive(Debug, Clone)]
pub struct EditSession {
    original: UIImage,
    steps: Vec<EditTransform>,
    undone: Vec<EditTransform>,
}

impl EditSession {
    pub fn new(image: UIImage) -> Self {
        Self {
            original: image,
            steps: Vec::new(),
            undone: Vec::new(),
        }
    }

    pub fn apply(&mut self, transform: EditTransform) -> Result<(), PhotoError> {
        // Validate against the current image before recording.
        let current = self.current_image()?;
        let _ = apply_edit(&current, &[transform])?;
        self.steps.push(transform);
        self.undone.clear();
        Ok(())
    }

    pub fn current_image(&self) -> Result<UIImage, PhotoError> {
        apply_edit(&self.original, &self.steps)
    }

    /// Undo the last step. Returns false when nothing is left
    /// to undo.
    pub fn undo(&mut self) -> bool {
        match self.steps.pop() {
            Some(step) => {
                self.undone.push(step);
                true
            }
            None => false,
        }
    }

    /// Redo the last undone step. Returns false when nothing
    /// is left to redo.
    pub fn redo(&mut self) -> bool {
        match self.undone.pop() {
            Some(step) => {
                self.steps.push(step);
                true
            }
            None => false,
        }
    }

    pub fn step_count(&self) -> usize {
        self.steps.len()
    }

    pub fn undone_count(&self) -> usize {
        self.undone.len()
    }
}

// ------------------------------------------------------------ observers

/// Delivery counts per change observer: `deliver` hands one
/// change to every registered observer and counts it.
#[derive(Debug, Default)]
pub struct ObserverDeliveryLog {
    deliveries: HashMap<u64, u32>,
}

impl ObserverDeliveryLog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, id: u64) {
        self.deliveries.entry(id).or_insert(0);
    }

    pub fn unregister(&mut self, id: u64) -> bool {
        self.deliveries.remove(&id).is_some()
    }

    pub fn deliver(&mut self, _change: &PHChange) {
        for count in self.deliveries.values_mut() {
            *count += 1;
        }
    }

    pub fn deliveries_for(&self, id: u64) -> Option<u32> {
        self.deliveries.get(&id).copied()
    }

    pub fn observer_count(&self) -> usize {
        self.deliveries.len()
    }

    pub fn total_deliveries(&self) -> u32 {
        self.deliveries.values().sum()
    }
}

// ------------------------------------------------------------ collections

/// How several smart predicates combine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PredicateCombination {
    All,
    Any,
}

/// Several `SmartPredicate`s combined: `All` needs every
/// predicate to match, `Any` needs one.
#[derive(Debug, Clone, Default)]
pub struct CombinedPredicate {
    pub combination: PredicateCombination,
    pub predicates: Vec<SmartPredicate>,
}

impl Default for PredicateCombination {
    fn default() -> Self {
        Self::All
    }
}

impl CombinedPredicate {
    pub fn all(predicates: Vec<SmartPredicate>) -> Self {
        Self {
            combination: PredicateCombination::All,
            predicates,
        }
    }

    pub fn any(predicates: Vec<SmartPredicate>) -> Self {
        Self {
            combination: PredicateCombination::Any,
            predicates,
        }
    }

    pub fn matches(&self, asset: &PHAsset) -> bool {
        match self.combination {
            PredicateCombination::All => self.predicates.iter().all(|p| p.matches(asset)),
            PredicateCombination::Any => self.predicates.iter().any(|p| p.matches(asset)),
        }
    }

    pub fn filter<'a>(&self, assets: &'a [&'a PHAsset]) -> Vec<&'a PHAsset> {
        assets
            .iter()
            .copied()
            .filter(|a| self.matches(a))
            .collect()
    }
}

/// A group of albums under one list name: albums are added by
/// title, and the group reports them in order.
#[derive(Debug, Default)]
pub struct AlbumGroup {
    pub name: String,
    albums: Vec<String>,
}

impl AlbumGroup {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_string(),
            albums: Vec::new(),
        }
    }

    pub fn add_album(&mut self, title: &str) {
        if !self.albums.iter().any(|a| a == title) {
            self.albums.push(title.to_string());
        }
    }

    pub fn remove_album(&mut self, title: &str) -> bool {
        let before = self.albums.len();
        self.albums.retain(|a| a != title);
        self.albums.len() != before
    }

    pub fn albums(&self) -> &[String] {
        &self.albums
    }

    pub fn album_count(&self) -> usize {
        self.albums.len()
    }
}

// ------------------------------------------------------------ shared

/// Whether a shared-album invite was accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InviteState {
    Pending,
    Accepted,
    Declined,
}

/// One invite to a shared album: who was invited and whether
/// they accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedAlbumInvite {
    pub email: String,
    pub state: InviteState,
}

impl SharedAlbumInvite {
    pub fn new(email: &str) -> Self {
        Self {
            email: email.to_string(),
            state: InviteState::Pending,
        }
    }

    pub fn accept(&mut self) {
        self.state = InviteState::Accepted;
    }

    pub fn decline(&mut self) {
        self.state = InviteState::Declined;
    }
}

/// The members of one shared album: invites plus accepted
/// subscribers, counted separately.
#[derive(Debug, Default)]
pub struct SharedAlbumMembers {
    invites: Vec<SharedAlbumInvite>,
}

impl SharedAlbumMembers {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn invite(&mut self, email: &str) {
        if !self.invites.iter().any(|i| i.email == email) {
            self.invites.push(SharedAlbumInvite::new(email));
        }
    }

    pub fn respond(&mut self, email: &str, accept: bool) -> bool {
        match self.invites.iter_mut().find(|i| i.email == email) {
            Some(invite) => {
                if accept {
                    invite.accept();
                } else {
                    invite.decline();
                }
                true
            }
            None => false,
        }
    }

    pub fn subscriber_count(&self) -> usize {
        self.invites
            .iter()
            .filter(|i| i.state == InviteState::Accepted)
            .count()
    }

    pub fn pending_count(&self) -> usize {
        self.invites
            .iter()
            .filter(|i| i.state == InviteState::Pending)
            .count()
    }

    pub fn invites(&self) -> &[SharedAlbumInvite] {
        &self.invites
    }
}

// ------------------------------------------------------------ fetch

/// One page of a fetch result: `page` is zero-based, `size` is
/// how many items a page holds.
pub fn fetch_page<'a, T>(items: &'a [T], page: usize, size: usize) -> &'a [T] {
    if size == 0 {
        return &[];
    }
    let start = page.saturating_mul(size);
    if start >= items.len() {
        return &[];
    }
    let end = (start + size).min(items.len());
    &items[start..end]
}

/// Sort assets by creation date, newest or oldest first.
pub fn sort_by_creation_date<'a>(
    assets: &[&'a PHAsset],
    newest_first: bool,
) -> Vec<&'a PHAsset> {
    let mut sorted: Vec<&PHAsset> = assets.to_vec();
    sorted.sort_by(|a, b| {
        if newest_first {
            b.creation_date
                .partial_cmp(&a.creation_date)
                .unwrap_or(std::cmp::Ordering::Equal)
        } else {
            a.creation_date
                .partial_cmp(&b.creation_date)
                .unwrap_or(std::cmp::Ordering::Equal)
        }
    });
    sorted
}

// ------------------------------------------------------------ requests

/// A creation request that also records where the photo was
/// taken. The location is kept on the request: `PHAsset`
/// carries no location field.
#[derive(Debug, Clone)]
pub struct CreationRequestWithLocation {
    pub image: UIImage,
    pub latitude: f64,
    pub longitude: f64,
}

impl CreationRequestWithLocation {
    pub fn new(image: UIImage, latitude: f64, longitude: f64) -> Result<Self, PhotoError> {
        if !(-90.0..=90.0).contains(&latitude) || !(-180.0..=180.0).contains(&longitude) {
            return Err(PhotoError::InvalidDimensions {
                width: 0,
                height: 0,
            });
        }
        Ok(Self {
            image,
            latitude,
            longitude,
        })
    }

    pub fn perform(&self, library: &mut PHPhotoLibrary) -> Result<u64, PhotoError> {
        library.save_image(self.image.clone())
    }
}

/// Export an asset's image as PNG bytes. A video asset has no
/// image to export.
pub fn export_asset_png(library: &PHPhotoLibrary, id: u64) -> Result<Vec<u8>, PhotoError> {
    let asset = library.asset(id)?;
    match &asset.image {
        Some(image) => Ok(image.png_data()),
        None => Err(PhotoError::UnknownAsset(id)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editing::EditTransform;
    use crate::MediaType;

    fn authorized_library() -> PHPhotoLibrary {
        let mut library = PHPhotoLibrary::new();
        library.request_authorization();
        library
    }

    fn red_image() -> UIImage {
        UIImage::solid(4, 4, [255, 0, 0, 255])
    }

    #[test]
    fn snapshot_diff_finds_added_and_removed_assets() {
        let mut library = authorized_library();
        let first = library.save_image(red_image()).unwrap();
        let before = LibrarySnapshot::take(&library).unwrap();
        assert_eq!(before.asset_count(), 1);
        assert_eq!(before.image_count, 1);
        assert_eq!(before.video_count, 0);
        let second = library.save_image(red_image()).unwrap();
        library.delete_asset(first).unwrap();
        let after = LibrarySnapshot::take(&library).unwrap();
        let (added, removed) = before.diff(&after);
        assert_eq!(added, vec![second]);
        assert_eq!(removed, vec![first]);
    }

    #[test]
    fn change_log_totals_insert_remove_change() {
        let mut log = LibraryChangeLog::new();
        log.record(PHChange {
            inserted: vec![1, 2],
            removed: vec![],
            changed: vec![3],
        });
        log.record(PHChange {
            inserted: vec![],
            removed: vec![1],
            changed: vec![2, 3],
        });
        assert_eq!(log.change_count(), 2);
        assert_eq!(log.inserted_total(), 2);
        assert_eq!(log.removed_total(), 1);
        assert_eq!(log.changed_total(), 3);
    }

    #[test]
    fn edit_session_undo_redo_restores_pixels() {
        let mut session = EditSession::new(red_image());
        session
            .apply(EditTransform::Crop {
                x: 0,
                y: 0,
                width: 2,
                height: 2,
            })
            .unwrap();
        assert_eq!(session.step_count(), 1);
        let cropped = session.current_image().unwrap();
        assert_eq!((cropped.width, cropped.height), (2, 2));
        assert!(session.undo());
        assert_eq!(session.step_count(), 0);
        let restored = session.current_image().unwrap();
        assert_eq!((restored.width, restored.height), (4, 4));
        assert!(session.redo());
        assert_eq!(session.current_image().unwrap().width, 2);
        assert_eq!(session.undone_count(), 0);
        assert!(session.undo());
        assert!(!session.undo());
        assert!(session.redo());
        assert!(!session.redo());
    }

    #[test]
    fn edit_session_rejects_out_of_bounds_crop() {
        let mut session = EditSession::new(red_image());
        let err = session
            .apply(EditTransform::Crop {
                x: 3,
                y: 3,
                width: 2,
                height: 2,
            })
            .unwrap_err();
        assert_eq!(session.step_count(), 0);
        assert!(matches!(
            err,
            PhotoError::InvalidDimensions {
                width: 2,
                height: 2
            }
        ));
    }

    #[test]
    fn observer_delivery_log_counts_per_observer() {
        let mut log = ObserverDeliveryLog::new();
        log.register(1);
        log.register(2);
        let change = PHChange {
            inserted: vec![7],
            removed: vec![],
            changed: vec![],
        };
        log.deliver(&change);
        log.deliver(&change);
        assert_eq!(log.deliveries_for(1), Some(2));
        assert_eq!(log.deliveries_for(2), Some(2));
        assert_eq!(log.total_deliveries(), 4);
        assert!(log.unregister(2));
        log.deliver(&change);
        assert_eq!(log.deliveries_for(1), Some(3));
        assert_eq!(log.deliveries_for(2), None);
        assert_eq!(log.observer_count(), 1);
    }

    #[test]
    fn combined_predicate_all_and_any() {
        let mut library = authorized_library();
        let image_id = library.save_image(red_image()).unwrap();
        library.save_video(2, 2).unwrap();
        let assets = library.fetch_assets().unwrap();
        let images_only = CombinedPredicate::all(vec![SmartPredicate {
            media_type: Some(MediaType::Image),
            ..Default::default()
        }]);
        let images = images_only.filter(&assets);
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].id, image_id);
        let any = CombinedPredicate::any(vec![
            SmartPredicate {
                media_type: Some(MediaType::Image),
                ..Default::default()
            },
            SmartPredicate {
                media_type: Some(MediaType::Video),
                ..Default::default()
            },
        ]);
        assert_eq!(any.filter(&assets).len(), 2);
        let none = CombinedPredicate::all(vec![
            SmartPredicate {
                media_type: Some(MediaType::Image),
                ..Default::default()
            },
            SmartPredicate {
                media_type: Some(MediaType::Video),
                ..Default::default()
            },
        ]);
        assert!(none.filter(&assets).is_empty());
    }

    #[test]
    fn album_group_dedupes_and_removes() {
        let mut group = AlbumGroup::new("Trips");
        group.add_album("Goa");
        group.add_album("Goa");
        group.add_album("Ladakh");
        assert_eq!(group.album_count(), 2);
        assert!(group.remove_album("Goa"));
        assert!(!group.remove_album("Goa"));
        assert_eq!(group.albums(), &["Ladakh".to_string()]);
    }

    #[test]
    fn shared_album_members_track_invites() {
        let mut members = SharedAlbumMembers::new();
        members.invite("a@example.com");
        members.invite("b@example.com");
        members.invite("a@example.com");
        assert_eq!(members.pending_count(), 2);
        assert!(members.respond("a@example.com", true));
        assert!(!members.respond("nobody@example.com", true));
        assert_eq!(members.subscriber_count(), 1);
        assert_eq!(members.pending_count(), 1);
        members.respond("b@example.com", false);
        assert_eq!(members.subscriber_count(), 1);
        assert_eq!(members.pending_count(), 0);
    }

    #[test]
    fn fetch_page_slices_and_sorts() {
        let mut library = authorized_library();
        for _ in 0..5 {
            library.save_image(red_image()).unwrap();
        }
        let assets = library.fetch_assets().unwrap();
        assert_eq!(fetch_page(&assets, 0, 2).len(), 2);
        assert_eq!(fetch_page(&assets, 2, 2).len(), 1);
        assert!(fetch_page(&assets, 3, 2).is_empty());
        assert!(fetch_page(&assets, 0, 0).is_empty());
        let sorted = sort_by_creation_date(&assets, true);
        assert_eq!(sorted.len(), 5);
    }

    #[test]
    fn creation_request_with_location_saves_and_exports() {
        let mut library = authorized_library();
        let request =
            CreationRequestWithLocation::new(red_image(), 37.3349, -122.0090).unwrap();
        let id = request.perform(&mut library).unwrap();
        let png = export_asset_png(&library, id).unwrap();
        assert!(!png.is_empty());
        assert_eq!(&png[1..4], b"PNG");
        assert!(CreationRequestWithLocation::new(red_image(), 100.0, 0.0).is_err());
        assert!(CreationRequestWithLocation::new(red_image(), 0.0, 200.0).is_err());
        let video_id = library.save_video(2, 2).unwrap();
        assert!(export_asset_png(&library, video_id).is_err());
    }
}
