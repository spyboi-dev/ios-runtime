//! Fetch results, fetch options, request options, collection
//! lists, and collection change requests.
//!
//! Milestone 53. `PHFetchOptions` narrows a fetch by media
//! type, hidden assets, sort order, and a limit, and
//! `PHFetchResult` holds the matching assets in order.
//! `PHCollectionList` groups collections and sublists;
//! `PHAssetCollectionChangeRequest` and
//! `PHCollectionListChangeRequest` record edits and apply them
//! to the library, returning typed errors for unknown ids
//! instead of silently dropping the edit.

use crate::{MediaType, PHAsset, PHPhotoLibrary, PhotoError};

/// How an image is delivered to the requester.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PHImageDeliveryMode {
    Opportunistic,
    HighQualityFormat,
    FastFormat,
}

/// How an image is resized for the requester.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PHImageResizeMode {
    None,
    Fast,
    Exact,
}

/// Which version of an asset an image request returns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PHImageVersion {
    Current,
    Unadjusted,
    Original,
}

/// Options for `PHImageManager` image requests.
#[derive(Debug, Clone, PartialEq)]
pub struct PHImageRequestOptions {
    pub delivery_mode: PHImageDeliveryMode,
    pub resize_mode: PHImageResizeMode,
    pub version: PHImageVersion,
    pub is_synchronous: bool,
    pub is_network_access_allowed: bool,
    /// Normalized crop rect (x, y, width, height) in [0, 1].
    pub normalized_crop_rect: (f64, f64, f64, f64),
}

impl Default for PHImageRequestOptions {
    fn default() -> Self {
        Self {
            delivery_mode: PHImageDeliveryMode::Opportunistic,
            resize_mode: PHImageResizeMode::Fast,
            version: PHImageVersion::Current,
            is_synchronous: false,
            is_network_access_allowed: false,
            normalized_crop_rect: (0.0, 0.0, 1.0, 1.0),
        }
    }
}

impl PHImageRequestOptions {
    pub fn new() -> Self {
        Self::default()
    }

    /// The crop rect is valid when it sits inside the unit square.
    pub fn crop_rect_is_valid(&self) -> bool {
        let (x, y, w, h) = self.normalized_crop_rect;
        x >= 0.0 && y >= 0.0 && w > 0.0 && h > 0.0 && x + w <= 1.0 && y + h <= 1.0
    }
}

/// How a video is delivered to the requester.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PHVideoDeliveryMode {
    Automatic,
    HighQualityFormat,
    FastFormat,
    MediumQualityFormat,
}

/// Options for `PHImageManager` video requests.
#[derive(Debug, Clone, PartialEq)]
pub struct PHVideoRequestOptions {
    pub delivery_mode: PHVideoDeliveryMode,
    pub version: PHImageVersion,
    pub is_network_access_allowed: bool,
}

impl Default for PHVideoRequestOptions {
    fn default() -> Self {
        Self {
            delivery_mode: PHVideoDeliveryMode::Automatic,
            version: PHImageVersion::Current,
            is_network_access_allowed: false,
        }
    }
}

impl PHVideoRequestOptions {
    pub fn new() -> Self {
        Self::default()
    }
}

/// Options for `PHImageManager` Live Photo requests.
#[derive(Debug, Clone, PartialEq)]
pub struct PHLivePhotoRequestOptions {
    pub delivery_mode: PHImageDeliveryMode,
    pub version: PHImageVersion,
    pub is_network_access_allowed: bool,
}

impl Default for PHLivePhotoRequestOptions {
    fn default() -> Self {
        Self {
            delivery_mode: PHImageDeliveryMode::Opportunistic,
            version: PHImageVersion::Current,
            is_network_access_allowed: false,
        }
    }
}

impl PHLivePhotoRequestOptions {
    pub fn new() -> Self {
        Self::default()
    }
}

/// Options narrowing a fetch: media type, hidden assets, sort
/// order, and a maximum count.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PHFetchOptions {
    pub media_type: Option<MediaType>,
    pub include_hidden: bool,
    pub include_all_burst_assets: bool,
    pub fetch_limit: Option<usize>,
    pub sort_ascending: bool,
}

impl PHFetchOptions {
    pub fn new() -> Self {
        Self {
            sort_ascending: true,
            ..Self::default()
        }
    }

    pub fn with_media_type(mut self, media_type: MediaType) -> Self {
        self.media_type = Some(media_type);
        self
    }

    pub fn with_fetch_limit(mut self, limit: usize) -> Self {
        self.fetch_limit = Some(limit);
        self
    }

    pub fn including_hidden(mut self) -> Self {
        self.include_hidden = true;
        self
    }

    pub fn sort_descending(mut self) -> Self {
        self.sort_ascending = false;
        self
    }
}

/// The ordered result of a fetch.
#[derive(Debug, Clone, Default)]
pub struct PHFetchResult<T> {
    objects: Vec<T>,
}

impl<T: Clone> PHFetchResult<T> {
    pub fn new(objects: Vec<T>) -> Self {
        Self { objects }
    }

    pub fn count(&self) -> usize {
        self.objects.len()
    }

    pub fn is_empty(&self) -> bool {
        self.objects.is_empty()
    }

    pub fn object_at(&self, index: usize) -> Option<&T> {
        self.objects.get(index)
    }

    pub fn first_object(&self) -> Option<&T> {
        self.objects.first()
    }

    pub fn last_object(&self) -> Option<&T> {
        self.objects.last()
    }

    pub fn objects(&self) -> &[T] {
        &self.objects
    }
}

impl<T: Clone + PartialEq> PHFetchResult<T> {
    pub fn contains(&self, item: &T) -> bool {
        self.objects.contains(item)
    }

    pub fn index_of(&self, item: &T) -> Option<usize> {
        self.objects.iter().position(|o| o == item)
    }
}

impl PHPhotoLibrary {
    /// Fetch assets narrowed by `options`: media type, hidden
    /// assets, creation-date sort order, and a limit. Requires
    /// authorization, like every other fetch.
    pub fn fetch_assets_with_options(
        &self,
        options: &PHFetchOptions,
    ) -> Result<PHFetchResult<PHAsset>, PhotoError> {
        let assets = self.fetch_assets()?;
        let mut selected: Vec<PHAsset> = assets
            .into_iter()
            .filter(|a| options.media_type.map_or(true, |t| a.media_type == t))
            .filter(|a| options.include_hidden || !a.is_hidden)
            .cloned()
            .collect();
        // Creation dates can tie (saved assets share one fixed
        // test date), so the id breaks ties and keeps the order
        // deterministic in both directions.
        if options.sort_ascending {
            selected.sort_by(|a, b| {
                a.creation_date
                    .partial_cmp(&b.creation_date)
                    .unwrap()
                    .then(a.id.cmp(&b.id))
            });
        } else {
            selected.sort_by(|a, b| {
                b.creation_date
                    .partial_cmp(&a.creation_date)
                    .unwrap()
                    .then(b.id.cmp(&a.id))
            });
        }
        if let Some(limit) = options.fetch_limit {
            selected.truncate(limit);
        }
        Ok(PHFetchResult::new(selected))
    }
}

/// A list of collections and sublists, as in `PHCollectionList`.
#[derive(Debug, Clone)]
pub struct PHCollectionList {
    pub id: u64,
    pub title: String,
    pub collection_ids: Vec<u64>,
    pub sublist_ids: Vec<u64>,
}

impl PHCollectionList {
    pub fn new(id: u64, title: impl Into<String>) -> Self {
        Self {
            id,
            title: title.into(),
            collection_ids: Vec::new(),
            sublist_ids: Vec::new(),
        }
    }

    pub fn add_collection(&mut self, collection_id: u64) {
        if !self.collection_ids.contains(&collection_id) {
            self.collection_ids.push(collection_id);
        }
    }

    pub fn remove_collection(&mut self, collection_id: u64) -> bool {
        let before = self.collection_ids.len();
        self.collection_ids.retain(|id| *id != collection_id);
        self.collection_ids.len() != before
    }

    pub fn add_sublist(&mut self, sublist_id: u64) {
        if !self.sublist_ids.contains(&sublist_id) {
            self.sublist_ids.push(sublist_id);
        }
    }

    pub fn collection_count(&self) -> usize {
        self.collection_ids.len()
    }
}

impl PHPhotoLibrary {
    pub fn create_collection_list(&mut self, title: impl Into<String>) -> Result<u64, PhotoError> {
        self.require_authorized()?;
        let id = self.next_collection_list;
        self.next_collection_list += 1;
        self.collection_lists.push(PHCollectionList::new(id, title));
        Ok(id)
    }

    pub fn collection_list(&self, id: u64) -> Result<&PHCollectionList, PhotoError> {
        self.require_authorized()?;
        self.collection_lists
            .iter()
            .find(|l| l.id == id)
            .ok_or(PhotoError::UnknownCollection(id))
    }

    pub fn collection_list_count(&self) -> Result<usize, PhotoError> {
        self.require_authorized()?;
        Ok(self.collection_lists.len())
    }
}

/// A recorded edit to one asset collection: assets to add,
/// assets to remove, and an optional new title.
#[derive(Debug, Clone, Default)]
pub struct PHAssetCollectionChangeRequest {
    pub collection_id: u64,
    pub add_asset_ids: Vec<u64>,
    pub remove_asset_ids: Vec<u64>,
    pub new_title: Option<String>,
}

impl PHAssetCollectionChangeRequest {
    pub fn new(collection_id: u64) -> Self {
        Self {
            collection_id,
            ..Self::default()
        }
    }

    pub fn add_asset(&mut self, asset_id: u64) {
        if !self.add_asset_ids.contains(&asset_id) {
            self.add_asset_ids.push(asset_id);
        }
    }

    pub fn remove_asset(&mut self, asset_id: u64) {
        if !self.remove_asset_ids.contains(&asset_id) {
            self.remove_asset_ids.push(asset_id);
        }
    }

    pub fn rename(&mut self, title: impl Into<String>) {
        self.new_title = Some(title.into());
    }

    /// Apply the edit to the library. Unknown assets and
    /// collections are typed errors; a title change applies
    /// even when the asset lists are empty.
    pub fn apply(&self, library: &mut PHPhotoLibrary) -> Result<(), PhotoError> {
        for asset_id in &self.add_asset_ids {
            library.add_asset_to_collection(self.collection_id, *asset_id)?;
        }
        for asset_id in &self.remove_asset_ids {
            library.remove_asset_from_collection(self.collection_id, *asset_id)?;
        }
        if let Some(title) = &self.new_title {
            let collection = library
                .collections
                .iter_mut()
                .find(|c| c.id == self.collection_id)
                .ok_or(PhotoError::UnknownCollection(self.collection_id))?;
            collection.title = title.clone();
        }
        Ok(())
    }
}

/// A recorded edit to one collection list: collections to add
/// or remove, and an optional new title.
#[derive(Debug, Clone, Default)]
pub struct PHCollectionListChangeRequest {
    pub list_id: u64,
    pub add_collection_ids: Vec<u64>,
    pub remove_collection_ids: Vec<u64>,
    pub new_title: Option<String>,
}

impl PHCollectionListChangeRequest {
    pub fn new(list_id: u64) -> Self {
        Self {
            list_id,
            ..Self::default()
        }
    }

    pub fn apply(&self, library: &mut PHPhotoLibrary) -> Result<(), PhotoError> {
        let list = library
            .collection_lists
            .iter_mut()
            .find(|l| l.id == self.list_id)
            .ok_or(PhotoError::UnknownCollection(self.list_id))?;
        for id in &self.add_collection_ids {
            // Only collections the library knows can join a list.
            if !library.collections.iter().any(|c| c.id == *id) {
                return Err(PhotoError::UnknownCollection(*id));
            }
            list.add_collection(*id);
        }
        for id in &self.remove_collection_ids {
            list.remove_collection(*id);
        }
        if let Some(title) = &self.new_title {
            list.title = title.clone();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AuthorizationStatus, UIImage};

    fn authorized_library_with_assets() -> PHPhotoLibrary {
        let mut library = PHPhotoLibrary::new();
        library.request_authorization();
        assert_eq!(library.authorization_status(), AuthorizationStatus::Authorized);
        for i in 0..5 {
            let image = UIImage::solid(2, 2, [255, 0, 0, 255]);
            let id = library.save_image(image).unwrap();
            let _ = i;
            let _ = id;
        }
        library
    }

    #[test]
    fn fetch_options_limit_and_sort() {
        let library = authorized_library_with_assets();
        let all = library
            .fetch_assets_with_options(&PHFetchOptions::new())
            .unwrap();
        assert_eq!(all.count(), 5);
        let limited = library
            .fetch_assets_with_options(&PHFetchOptions::new().with_fetch_limit(2))
            .unwrap();
        assert_eq!(limited.count(), 2);
        assert_eq!(limited.object_at(0).unwrap().id, 1);
        assert_eq!(limited.last_object().unwrap().id, 2);
        let descending = library
            .fetch_assets_with_options(&PHFetchOptions::new().sort_descending())
            .unwrap();
        assert_eq!(descending.first_object().unwrap().id, 5);
        assert_eq!(descending.last_object().unwrap().id, 1);
    }

    #[test]
    fn fetch_options_media_type_filter() {
        let mut library = authorized_library_with_assets();
        library.save_video(2, 2).unwrap();
        let images = library
            .fetch_assets_with_options(
                &PHFetchOptions::new().with_media_type(MediaType::Image),
            )
            .unwrap();
        assert_eq!(images.count(), 5);
        let videos = library
            .fetch_assets_with_options(
                &PHFetchOptions::new().with_media_type(MediaType::Video),
            )
            .unwrap();
        assert_eq!(videos.count(), 1);
    }

    #[test]
    fn fetch_result_index_and_contains() {
        let result = PHFetchResult::new(vec![1u64, 2, 3]);
        assert_eq!(result.count(), 3);
        assert_eq!(result.object_at(1), Some(&2));
        assert_eq!(result.object_at(3), None);
        assert!(result.contains(&2));
        assert!(!result.contains(&9));
        assert_eq!(result.index_of(&3), Some(2));
        assert!(PHFetchResult::<u64>::new(vec![]).is_empty());
    }

    #[test]
    fn image_request_options_crop_rect_validation() {
        let mut options = PHImageRequestOptions::new();
        assert!(options.crop_rect_is_valid());
        options.normalized_crop_rect = (0.5, 0.5, 0.6, 0.6);
        assert!(!options.crop_rect_is_valid());
        options.normalized_crop_rect = (0.25, 0.25, 0.5, 0.5);
        assert!(options.crop_rect_is_valid());
        assert_eq!(options.delivery_mode, PHImageDeliveryMode::Opportunistic);
    }

    #[test]
    fn collection_list_change_request() {
        let mut library = authorized_library_with_assets();
        let album = library.create_album("Album").unwrap();
        let list = library.create_collection_list("All").unwrap();
        assert_eq!(library.collection_list_count().unwrap(), 1);
        let mut request = PHCollectionListChangeRequest::new(list);
        request.add_collection_ids.push(album);
        request.new_title = Some("Everything".to_string());
        request.apply(&mut library).unwrap();
        let list_id = list;
        let list = library.collection_list(list_id).unwrap();
        assert_eq!(list.collection_count(), 1);
        assert_eq!(list.title, "Everything");
        // Adding the same collection again does not duplicate it.
        let mut again = PHCollectionListChangeRequest::new(list_id);
        again.add_collection_ids.push(album);
        again.apply(&mut library).unwrap();
        assert_eq!(library.collection_list(list_id).unwrap().collection_count(), 1);
        // Unknown collections cannot join a list.
        let mut bad = PHCollectionListChangeRequest::new(list_id);
        bad.add_collection_ids.push(999);
        assert!(bad.apply(&mut library).is_err());
    }

    #[test]
    fn asset_collection_change_request_add_remove_rename() {
        let mut library = authorized_library_with_assets();
        let album = library.create_album("Album").unwrap();
        let (first, second) = {
            let assets = library.fetch_assets().unwrap();
            (assets[0].id, assets[1].id)
        };
        let mut request = PHAssetCollectionChangeRequest::new(album);
        request.add_asset(first);
        request.add_asset(second);
        request.add_asset(first);
        assert_eq!(request.add_asset_ids.len(), 2);
        request.apply(&mut library).unwrap();
        assert_eq!(library.collection(album).unwrap().asset_count(), 2);
        let mut remove = PHAssetCollectionChangeRequest::new(album);
        remove.remove_asset(first);
        remove.rename("Renamed");
        remove.apply(&mut library).unwrap();
        let collection = library.collection(album).unwrap();
        assert_eq!(collection.asset_count(), 1);
        assert_eq!(collection.title, "Renamed");
        // Removing an asset that is not a member is an error.
        let mut bad = PHAssetCollectionChangeRequest::new(album);
        bad.remove_asset(first);
        assert!(bad.apply(&mut library).is_err());
    }

    #[test]
    fn video_and_live_photo_request_options_defaults() {
        let video = PHVideoRequestOptions::new();
        assert_eq!(video.delivery_mode, PHVideoDeliveryMode::Automatic);
        assert!(!video.is_network_access_allowed);
        let live = PHLivePhotoRequestOptions::new();
        assert_eq!(live.delivery_mode, PHImageDeliveryMode::Opportunistic);
        assert_eq!(live.version, PHImageVersion::Current);
    }
}
