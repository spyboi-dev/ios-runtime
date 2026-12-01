//! Cloud shared albums: mock sync between libraries.
//!
//! A shared album lives in a hub both libraries attach to — the
//! stand-in for iCloud. Publishing copies an asset into the hub;
//! syncing pulls assets the library has not seen yet into itself
//! as new local assets. The hub never talks to a server; it is
//! shared in-memory state, so two libraries in one process can
//! prove the publish/sync round trip. Sync never duplicates: a
//! local asset remembers the shared id it came from.

use crate::{MediaType, PHPhotoLibrary, PhotoError, UIImage};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

/// One asset as stored in a shared album.
#[derive(Debug, Clone)]
pub struct SharedAsset {
    pub shared_id: u64,
    pub media_type: MediaType,
    pub width: u32,
    pub height: u32,
    pub image: Option<UIImage>,
}

/// One shared album in the hub.
#[derive(Debug, Clone)]
pub struct SharedAlbum {
    pub id: u64,
    pub name: String,
    pub assets: Vec<SharedAsset>,
}

#[derive(Debug, Default)]
pub struct SharedAlbumState {
    pub albums: HashMap<u64, SharedAlbum>,
    pub next_album: u64,
    pub next_asset: u64,
}

impl SharedAlbumState {
    pub fn new() -> Self {
        Self {
            albums: HashMap::new(),
            next_album: 1,
            next_asset: 1,
        }
    }
}

/// The hub: shared state both libraries attach to.
pub type SharedAlbumHub = Rc<RefCell<SharedAlbumState>>;

pub fn new_shared_hub() -> SharedAlbumHub {
    Rc::new(RefCell::new(SharedAlbumState::new()))
}

impl PHPhotoLibrary {
    /// Attach a shared-album hub, the stand-in for iCloud.
    pub fn attach_shared_hub(&mut self, hub: SharedAlbumHub) {
        self.shared_hub = Some(hub);
    }

    pub fn has_shared_hub(&self) -> bool {
        self.shared_hub.is_some()
    }

    pub fn create_shared_album(&mut self, name: impl Into<String>) -> Result<u64, PhotoError> {
        self.require_authorized()?;
        let hub = self.shared_hub.clone().ok_or(PhotoError::UnknownSharedAlbum(0))?;
        let mut state = hub.borrow_mut();
        let id = state.next_album;
        state.next_album += 1;
        state.albums.insert(
            id,
            SharedAlbum {
                id,
                name: name.into(),
                assets: Vec::new(),
            },
        );
        Ok(id)
    }

    /// Publish a local asset into a shared album. Returns the
    /// shared asset id.
    pub fn publish_to_shared_album(
        &mut self,
        album_id: u64,
        asset_id: u64,
    ) -> Result<u64, PhotoError> {
        self.require_authorized()?;
        let asset = self
            .assets
            .iter()
            .find(|a| a.id == asset_id)
            .ok_or(PhotoError::UnknownAsset(asset_id))?;
        let shared_asset = SharedAsset {
            shared_id: 0,
            media_type: asset.media_type,
            width: asset.width,
            height: asset.height,
            image: asset.image.clone(),
        };
        let hub = self.shared_hub.clone().ok_or(PhotoError::UnknownSharedAlbum(0))?;
        let mut state = hub.borrow_mut();
        if !state.albums.contains_key(&album_id) {
            return Err(PhotoError::UnknownSharedAlbum(album_id));
        }
        let shared_id = state.next_asset;
        state.next_asset += 1;
        let mut shared_asset = shared_asset;
        shared_asset.shared_id = shared_id;
        state
            .albums
            .get_mut(&album_id)
            .expect("album checked above")
            .assets
            .push(shared_asset);
        Ok(shared_id)
    }

    /// Pull shared assets this library has not seen yet into
    /// itself as new local assets. Returns the new local ids.
    pub fn sync_shared_album(&mut self, album_id: u64) -> Result<Vec<u64>, PhotoError> {
        self.require_authorized()?;
        let hub = self.shared_hub.clone().ok_or(PhotoError::UnknownSharedAlbum(0))?;
        let shared_assets: Vec<SharedAsset> = {
            let state = hub.borrow();
            let album = state
                .albums
                .get(&album_id)
                .ok_or(PhotoError::UnknownSharedAlbum(album_id))?;
            album.assets.clone()
        };
        let mut new_ids = Vec::new();
        for shared in shared_assets {
            let already_here = self.shared_origins.values().any(|id| *id == shared.shared_id);
            if already_here {
                continue;
            }
            let local_id = match shared.media_type {
                MediaType::Image => {
                    let image = shared.image.clone().unwrap_or_else(|| {
                        UIImage::solid(shared.width, shared.height, [0, 0, 0, 255])
                    });
                    self.save_image(image)?
                }
                _ => self.save_video(shared.width, shared.height)?,
            };
            self.shared_origins.insert(local_id, shared.shared_id);
            new_ids.push(local_id);
        }
        Ok(new_ids)
    }

    pub fn shared_album_asset_count(&self, album_id: u64) -> Result<usize, PhotoError> {
        self.require_authorized()?;
        let hub = self.shared_hub.clone().ok_or(PhotoError::UnknownSharedAlbum(0))?;
        let state = hub.borrow();
        let album = state
            .albums
            .get(&album_id)
            .ok_or(PhotoError::UnknownSharedAlbum(album_id))?;
        Ok(album.assets.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn authorized_library() -> PHPhotoLibrary {
        let mut library = PHPhotoLibrary::new();
        library.request_authorization();
        library
    }

    #[test]
    fn shared_album_syncs_between_two_libraries_without_duplicates() {
        let hub = new_shared_hub();
        let mut alice = authorized_library();
        let mut bob = authorized_library();
        alice.attach_shared_hub(Rc::clone(&hub));
        bob.attach_shared_hub(Rc::clone(&hub));
        let album = alice.create_shared_album("Family").unwrap();
        let image_id = alice
            .save_image(UIImage::solid(3, 3, [9, 8, 7, 255]))
            .unwrap();
        let video_id = alice.save_video(1280, 720).unwrap();
        let shared_image = alice.publish_to_shared_album(album, image_id).unwrap();
        let shared_video = alice.publish_to_shared_album(album, video_id).unwrap();
        assert_ne!(shared_image, shared_video);
        assert_eq!(alice.shared_album_asset_count(album).unwrap(), 2);

        let pulled = bob.sync_shared_album(album).unwrap();
        assert_eq!(pulled.len(), 2);
        assert_eq!(bob.asset_count(), 2);
        let first = bob.asset(pulled[0]).unwrap();
        assert!(first.is_image());
        assert_eq!(first.image.as_ref().unwrap().pixel(0, 0), Some([9, 8, 7, 255]));
        let second = bob.asset(pulled[1]).unwrap();
        assert!(second.is_video());

        // A second sync pulls nothing: no duplicates.
        assert!(bob.sync_shared_album(album).unwrap().is_empty());
        assert_eq!(bob.asset_count(), 2);
    }

    #[test]
    fn shared_album_requires_a_hub_and_a_known_album() {
        let mut library = authorized_library();
        assert!(matches!(
            library.create_shared_album("No hub"),
            Err(PhotoError::UnknownSharedAlbum(0))
        ));
        library.attach_shared_hub(new_shared_hub());
        let id = library
            .save_image(UIImage::solid(1, 1, [0, 0, 0, 255]))
            .unwrap();
        assert!(matches!(
            library.publish_to_shared_album(99, id),
            Err(PhotoError::UnknownSharedAlbum(99))
        ));
        assert!(matches!(
            library.sync_shared_album(99),
            Err(PhotoError::UnknownSharedAlbum(99))
        ));
    }
}
