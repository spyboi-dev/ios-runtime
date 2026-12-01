//! Photos round 3: change requests, creation requests, editing
//! input, live photos, and asset resources.
//!
//! Milestone 44. `PHAssetChangeRequest` edits an asset's
//! favorite and hidden flags through the library, and its
//! `perform` reports the change to observers. `PHAssetCreationRequest`
//! saves a new image or video asset through the library.
//! `PHContentEditingInput` hands an editor the asset's image;
//! editing it returns a `PHContentEditingOutput` with the real
//! edited pixels. `PHLivePhoto` pairs an image asset with its
//! video asset. `PHAssetResource` names one resource of an asset
//! with its bytes, and `PHAssetResourceManager` hands those
//! bytes back. None of this touches the photo roll on disk:
//! everything lives in the in-memory library.

use crate::editing::{apply_edit, EditTransform, PHContentEditingOutput};
use crate::{MediaType, PHAsset, PHPhotoLibrary, PhotoError, UIImage};

/// A change request for one asset: favorite and hidden flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PHAssetChangeRequest {
    pub asset_id: u64,
    pub favorite: Option<bool>,
    pub hidden: Option<bool>,
}

impl PHAssetChangeRequest {
    pub fn new(asset_id: u64) -> Self {
        Self {
            asset_id,
            favorite: None,
            hidden: None,
        }
    }

    pub fn set_favorite(mut self, favorite: bool) -> Self {
        self.favorite = Some(favorite);
        self
    }

    pub fn set_hidden(mut self, hidden: bool) -> Self {
        self.hidden = Some(hidden);
        self
    }

    /// Apply the flags to the asset in the library. An unknown
    /// asset is a typed error; a request that changes nothing
    /// still succeeds.
    pub fn perform(&self, library: &mut PHPhotoLibrary) -> Result<(), PhotoError> {
        library.apply_asset_change(self)
    }
}

/// A creation request: a new image or video asset, saved
/// through the library. Returns the new asset id.
#[derive(Debug, Clone)]
pub enum PHAssetCreationRequest {
    Image(UIImage),
    Video { width: u32, height: u32 },
}

impl PHAssetCreationRequest {
    pub fn new_image(image: UIImage) -> Self {
        Self::Image(image)
    }

    pub fn new_video(width: u32, height: u32) -> Self {
        Self::Video { width, height }
    }

    pub fn perform(&self, library: &mut PHPhotoLibrary) -> Result<u64, PhotoError> {
        match self {
            Self::Image(image) => library.save_image(image.clone()),
            Self::Video { width, height } => library.save_video(*width, *height),
        }
    }
}

/// Editing input: the asset's full-size image plus any
/// adjustment data from a previous edit.
#[derive(Debug, Clone)]
pub struct PHContentEditingInput {
    pub asset_id: u64,
    pub full_size_image: Option<UIImage>,
    pub display_size_image: Option<UIImage>,
    pub adjustment_data: Option<Vec<u8>>,
}

impl PHContentEditingInput {
    pub fn from_asset(asset: &PHAsset) -> Result<Self, PhotoError> {
        Ok(Self {
            asset_id: asset.id,
            full_size_image: asset.image.clone(),
            display_size_image: asset.image.clone(),
            adjustment_data: None,
        })
    }

    pub fn with_adjustment_data(mut self, data: Vec<u8>) -> Self {
        self.adjustment_data = Some(data);
        self
    }

    /// Edit the full-size image with real pixel transforms.
    /// No image in the input is a typed error.
    pub fn edit(&self, transforms: &[EditTransform]) -> Result<PHContentEditingOutput, PhotoError> {
        let image = self
            .full_size_image
            .as_ref()
            .ok_or(PhotoError::UnsupportedFormat("asset has no image".to_string()))?;
        let edited = apply_edit(image, transforms)?;
        Ok(PHContentEditingOutput {
            image: edited,
            adjustment_data: format!("{} transform(s)", transforms.len()),
        })
    }
}

/// A live photo: a still image asset paired with its video
/// asset. Both ids must be assets in the library.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PHLivePhoto {
    pub image_asset_id: u64,
    pub video_asset_id: u64,
}

impl PHLivePhoto {
    pub fn new(image_asset_id: u64, video_asset_id: u64) -> Self {
        Self {
            image_asset_id,
            video_asset_id,
        }
    }

    /// Check both ids exist in the library, with the right
    /// media types.
    pub fn validate(&self, library: &PHPhotoLibrary) -> Result<(), PhotoError> {
        let image = library.asset(self.image_asset_id)?;
        let video = library.asset(self.video_asset_id)?;
        if image.media_type != MediaType::Image {
            return Err(PhotoError::UnsupportedFormat(format!(
                "asset {} is not an image",
                self.image_asset_id
            )));
        }
        if video.media_type != MediaType::Video {
            return Err(PhotoError::UnsupportedFormat(format!(
                "asset {} is not a video",
                self.video_asset_id
            )));
        }
        Ok(())
    }
}

/// One resource of an asset: its type, uniform type identifier,
/// and bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PHAssetResourceType {
    Photo,
    Video,
    AdjustmentData,
    FullSizePhoto,
}

/// A resource of an asset, holding its bytes in memory.
#[derive(Debug, Clone, PartialEq)]
pub struct PHAssetResource {
    pub asset_id: u64,
    pub resource_type: PHAssetResourceType,
    pub uniform_type_identifier: String,
    data: Vec<u8>,
}

impl PHAssetResource {
    pub fn new(
        asset_id: u64,
        resource_type: PHAssetResourceType,
        uniform_type_identifier: &str,
        data: Vec<u8>,
    ) -> Self {
        Self {
            asset_id,
            resource_type,
            uniform_type_identifier: uniform_type_identifier.to_string(),
            data,
        }
    }

    pub fn data(&self) -> &[u8] {
        &self.data
    }

    pub fn data_len(&self) -> usize {
        self.data.len()
    }
}

/// The resource manager: hands a resource's bytes back.
#[derive(Debug, Default)]
pub struct PHAssetResourceManager;

impl PHAssetResourceManager {
    pub fn new() -> Self {
        Self
    }

    /// The resource's bytes, as stored. The manager holds no
    /// state of its own; the bytes live on the resource.
    pub fn request_data(&self, resource: &PHAssetResource) -> Vec<u8> {
        resource.data.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AuthorizationStatus;

    fn authorized_library() -> PHPhotoLibrary {
        let mut library = PHPhotoLibrary::new();
        assert_eq!(library.request_authorization(), AuthorizationStatus::Authorized);
        library
    }

    #[test]
    fn change_request_sets_favorite_and_hidden() {
        let mut library = authorized_library();
        let id = library.save_image(UIImage::solid(2, 2, [255, 0, 0, 255])).unwrap();
        assert!(!library.asset(id).unwrap().is_favorite);
        PHAssetChangeRequest::new(id)
            .set_favorite(true)
            .set_hidden(true)
            .perform(&mut library)
            .unwrap();
        let asset = library.asset(id).unwrap();
        assert!(asset.is_favorite);
        assert!(asset.is_hidden);
        // A no-op change still succeeds.
        PHAssetChangeRequest::new(id).perform(&mut library).unwrap();
        assert!(library.asset(id).unwrap().is_favorite);
        // Unknown asset is a typed error.
        assert!(PHAssetChangeRequest::new(999)
            .set_favorite(true)
            .perform(&mut library)
            .is_err());
    }

    #[test]
    fn creation_request_saves_image_and_video() {
        let mut library = authorized_library();
        let image_id = PHAssetCreationRequest::new_image(UIImage::solid(4, 4, [0, 255, 0, 255]))
            .perform(&mut library)
            .unwrap();
        let video_id = PHAssetCreationRequest::new_video(1920, 1080)
            .perform(&mut library)
            .unwrap();
        assert_eq!(library.asset_count(), 2);
        assert!(library.asset(image_id).unwrap().is_image());
        assert!(library.asset(video_id).unwrap().is_video());
        assert_eq!(library.asset(video_id).unwrap().width, 1920);
    }

    #[test]
    fn editing_input_edits_real_pixels() {
        let mut library = authorized_library();
        let id = library.save_image(UIImage::solid(4, 4, [255, 0, 0, 255])).unwrap();
        let asset = library.asset(id).unwrap();
        let input = PHContentEditingInput::from_asset(asset).unwrap();
        assert!(input.full_size_image.is_some());
        let output = input
            .edit(&[EditTransform::Crop {
                x: 0,
                y: 0,
                width: 2,
                height: 2,
            }])
            .unwrap();
        assert_eq!(output.image.width, 2);
        assert_eq!(output.image.height, 2);
        assert_eq!(output.image.pixel(0, 0), Some([255, 0, 0, 255]));
        // A video asset has no image to edit.
        let video_id = library.save_video(640, 480).unwrap();
        let video = library.asset(video_id).unwrap();
        let input = PHContentEditingInput::from_asset(video).unwrap();
        assert!(input.edit(&[EditTransform::FlipHorizontal]).is_err());
    }

    #[test]
    fn live_photo_validates_both_assets() {
        let mut library = authorized_library();
        let image_id = library.save_image(UIImage::solid(2, 2, [0, 0, 255, 255])).unwrap();
        let video_id = library.save_video(640, 480).unwrap();
        let live = PHLivePhoto::new(image_id, video_id);
        assert!(live.validate(&library).is_ok());
        assert_eq!(live.image_asset_id, image_id);
        assert_eq!(live.video_asset_id, video_id);
        // Swapped: the image id is not a video.
        assert!(PHLivePhoto::new(video_id, image_id).validate(&library).is_err());
        // Unknown id.
        assert!(PHLivePhoto::new(image_id, 999).validate(&library).is_err());
    }

    #[test]
    fn resource_manager_returns_the_bytes() {
        let manager = PHAssetResourceManager::new();
        let resource = PHAssetResource::new(
            7,
            PHAssetResourceType::Photo,
            "public.jpeg",
            vec![1, 2, 3, 4, 5],
        );
        assert_eq!(resource.asset_id, 7);
        assert_eq!(resource.resource_type, PHAssetResourceType::Photo);
        assert_eq!(resource.uniform_type_identifier, "public.jpeg");
        assert_eq!(resource.data_len(), 5);
        assert_eq!(manager.request_data(&resource), vec![1, 2, 3, 4, 5]);
    }
}
