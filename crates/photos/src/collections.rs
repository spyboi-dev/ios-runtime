//! Asset collections: albums and smart albums.
//!
//! An album holds an explicit list of asset ids, in order. A
//! smart album holds a predicate and evaluates it against the
//! library on every fetch, so it always reflects the current
//! assets. Both are fetched through the library, which enforces
//! authorization the same way asset fetches do.

use crate::{MediaType, PHAsset, PHPhotoLibrary, PhotoError};

/// What kind of collection this is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CollectionType {
    Album,
    SmartAlbum,
    Moment,
}

/// The predicate behind a smart album: asset type and creation
/// date bounds, each optional. All set fields must match.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SmartPredicate {
    pub media_type: Option<MediaType>,
    pub min_creation_date: Option<f64>,
    pub max_creation_date: Option<f64>,
}

impl SmartPredicate {
    pub fn matches(&self, asset: &PHAsset) -> bool {
        if let Some(media_type) = self.media_type {
            if asset.media_type != media_type {
                return false;
            }
        }
        if let Some(min) = self.min_creation_date {
            if asset.creation_date < min {
                return false;
            }
        }
        if let Some(max) = self.max_creation_date {
            if asset.creation_date > max {
                return false;
            }
        }
        true
    }
}

/// One collection: a title, a type, and either member ids (an
/// album) or a predicate (a smart album).
#[derive(Debug, Clone)]
pub struct PHAssetCollection {
    pub id: u64,
    pub title: String,
    pub collection_type: CollectionType,
    pub asset_ids: Vec<u64>,
    pub predicate: Option<SmartPredicate>,
}

impl PHAssetCollection {
    pub fn asset_count(&self) -> usize {
        self.asset_ids.len()
    }
}

impl PHPhotoLibrary {
    pub fn create_album(&mut self, title: impl Into<String>) -> Result<u64, PhotoError> {
        self.require_authorized()?;
        let id = self.next_collection;
        self.next_collection += 1;
        self.collections.push(PHAssetCollection {
            id,
            title: title.into(),
            collection_type: CollectionType::Album,
            asset_ids: Vec::new(),
            predicate: None,
        });
        Ok(id)
    }

    pub fn create_smart_album(
        &mut self,
        title: impl Into<String>,
        predicate: SmartPredicate,
    ) -> Result<u64, PhotoError> {
        self.require_authorized()?;
        let id = self.next_collection;
        self.next_collection += 1;
        self.collections.push(PHAssetCollection {
            id,
            title: title.into(),
            collection_type: CollectionType::SmartAlbum,
            asset_ids: Vec::new(),
            predicate: Some(predicate),
        });
        Ok(id)
    }

    pub fn collection(&self, id: u64) -> Result<&PHAssetCollection, PhotoError> {
        self.require_authorized()?;
        self.collections
            .iter()
            .find(|c| c.id == id)
            .ok_or(PhotoError::UnknownCollection(id))
    }

    pub fn collection_titles(&self) -> Result<Vec<String>, PhotoError> {
        self.require_authorized()?;
        Ok(self.collections.iter().map(|c| c.title.clone()).collect())
    }

    pub fn add_asset_to_collection(
        &mut self,
        collection_id: u64,
        asset_id: u64,
    ) -> Result<(), PhotoError> {
        self.require_authorized()?;
        if !self.assets.iter().any(|a| a.id == asset_id) {
            return Err(PhotoError::UnknownAsset(asset_id));
        }
        let collection = self
            .collections
            .iter_mut()
            .find(|c| c.id == collection_id)
            .ok_or(PhotoError::UnknownCollection(collection_id))?;
        if collection.collection_type == CollectionType::SmartAlbum {
            return Err(PhotoError::InvalidImageData(
                "cannot add assets to a smart album by hand".to_string(),
            ));
        }
        if !collection.asset_ids.contains(&asset_id) {
            collection.asset_ids.push(asset_id);
        }
        Ok(())
    }

    pub fn remove_asset_from_collection(
        &mut self,
        collection_id: u64,
        asset_id: u64,
    ) -> Result<(), PhotoError> {
        self.require_authorized()?;
        let collection = self
            .collections
            .iter_mut()
            .find(|c| c.id == collection_id)
            .ok_or(PhotoError::UnknownCollection(collection_id))?;
        let before = collection.asset_ids.len();
        collection.asset_ids.retain(|id| *id != asset_id);
        if collection.asset_ids.len() == before {
            return Err(PhotoError::UnknownAsset(asset_id));
        }
        Ok(())
    }

    /// Fetch a collection's assets. A smart album evaluates its
    /// predicate over the whole library; an album returns its
    /// members in order, skipping assets deleted since.
    pub fn fetch_collection_assets(
        &self,
        collection_id: u64,
    ) -> Result<Vec<&PHAsset>, PhotoError> {
        self.require_authorized()?;
        let collection = self
            .collections
            .iter()
            .find(|c| c.id == collection_id)
            .ok_or(PhotoError::UnknownCollection(collection_id))?;
        match &collection.predicate {
            Some(predicate) => Ok(self
                .assets
                .iter()
                .filter(|a| predicate.matches(a))
                .collect()),
            None => Ok(collection
                .asset_ids
                .iter()
                .filter_map(|id| self.assets.iter().find(|a| a.id == *id))
                .collect()),
        }
    }

    pub fn delete_collection(&mut self, id: u64) -> Result<(), PhotoError> {
        self.require_authorized()?;
        let before = self.collections.len();
        self.collections.retain(|c| c.id != id);
        if self.collections.len() == before {
            return Err(PhotoError::UnknownCollection(id));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::UIImage;

    fn library_with_assets() -> (PHPhotoLibrary, u64, u64) {
        let mut library = PHPhotoLibrary::new();
        library.request_authorization();
        let image = library
            .save_image(UIImage::solid(2, 2, [1, 2, 3, 255]))
            .unwrap();
        let video = library.save_video(1920, 1080).unwrap();
        (library, image, video)
    }

    #[test]
    fn album_holds_members_in_order_and_dedupes() {
        let (mut library, image, video) = library_with_assets();
        let album = library.create_album("Trip").unwrap();
        library.add_asset_to_collection(album, video).unwrap();
        library.add_asset_to_collection(album, image).unwrap();
        library.add_asset_to_collection(album, image).unwrap();
        let assets = library.fetch_collection_assets(album).unwrap();
        assert_eq!(assets.len(), 2);
        assert_eq!(assets[0].id, video);
        assert_eq!(assets[1].id, image);
        library.remove_asset_from_collection(album, video).unwrap();
        assert_eq!(library.fetch_collection_assets(album).unwrap().len(), 1);
        assert_eq!(library.collection_titles().unwrap(), vec!["Trip"]);
    }

    #[test]
    fn smart_album_evaluates_its_predicate_on_fetch() {
        let (mut library, image, video) = library_with_assets();
        let smart = library
            .create_smart_album(
                "Videos",
                SmartPredicate {
                    media_type: Some(MediaType::Video),
                    ..Default::default()
                },
            )
            .unwrap();
        let assets = library.fetch_collection_assets(smart).unwrap();
        assert_eq!(assets.len(), 1);
        assert_eq!(assets[0].id, video);
        // Adding by hand to a smart album is an error.
        assert!(library
            .add_asset_to_collection(smart, image)
            .is_err());
        // A new video appears in the smart album without any add.
        library.save_video(640, 480).unwrap();
        assert_eq!(library.fetch_collection_assets(smart).unwrap().len(), 2);
    }

    #[test]
    fn collection_errors_are_typed() {
        let (mut library, image, _video) = library_with_assets();
        assert!(matches!(
            library.fetch_collection_assets(99),
            Err(PhotoError::UnknownCollection(99))
        ));
        assert!(matches!(
            library.delete_collection(99),
            Err(PhotoError::UnknownCollection(99))
        ));
        let album = library.create_album("Empty").unwrap();
        assert!(matches!(
            library.add_asset_to_collection(album, 99),
            Err(PhotoError::UnknownAsset(99))
        ));
        assert!(matches!(
            library.remove_asset_from_collection(album, image),
            Err(PhotoError::UnknownAsset(_))
        ));
    }
}
