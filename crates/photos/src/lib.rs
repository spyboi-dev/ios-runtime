//! Photos-compatible photo library, assets, and image picker.
//!
//! `PHPhotoLibrary` holds assets in memory and enforces the
//! authorization flow: fetching or saving while unauthorized is a
//! typed error, never an empty result. `UIImage` stores RGBA pixels
//! and encodes/decodes PNG through the `image` crate; JPEG and
//! other formats return a typed `UnsupportedFormat` error instead
//! of a silent fallback. The picker returns a canned 2x2 test
//! image through the delegate, the same way a real picker hands
//! back the image the user chose.

pub mod collections;
pub mod editing;
pub mod fetch;
pub mod observers;
pub mod requests;
pub mod round2;
pub mod round3;
pub mod round4;
pub mod round5;
pub mod round6;
pub mod round7;
pub mod round8;
pub mod round9;
pub mod round10;
pub mod round11;
pub mod round12;
pub mod round13;
pub mod round14;
pub mod round15;
pub mod shared;

pub use round4::{
    accumulating_observer4, diff_library4, diff_snapshots4, snapshot4, AssetChange4,
    AssetFieldChange4, AssetFingerprint4, ChangeAccumulator4, SnapshotDiff4,
};

pub use fetch::{
    PHAssetCollectionChangeRequest, PHCollectionList, PHCollectionListChangeRequest, PHFetchOptions,
    PHFetchResult, PHImageDeliveryMode, PHImageRequestOptions, PHImageResizeMode, PHImageVersion,
    PHLivePhotoRequestOptions, PHVideoDeliveryMode, PHVideoRequestOptions,
};

pub use requests::{
    PHAssetChangeRequest, PHAssetCreationRequest, PHAssetResource, PHAssetResourceManager,
    PHAssetResourceType, PHContentEditingInput, PHLivePhoto,
};
pub use round2::{
    AlbumGroup, CombinedPredicate, CreationRequestWithLocation, EditSession,
    LibraryChangeLog, LibrarySnapshot, ObserverDeliveryLog, PredicateCombination,
    SharedAlbumInvite, SharedAlbumMembers,
};

use std::collections::HashMap;
use std::fmt;
use std::io::Cursor;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PhotoError {
    Unauthorized,
    UnknownAsset(u64),
    UnknownCollection(u64),
    UnknownSharedAlbum(u64),
    InvalidImageData(String),
    UnsupportedFormat(String),
    InvalidDimensions { width: u32, height: u32 },
}

impl fmt::Display for PhotoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unauthorized => write!(f, "photo library access is not authorized"),
            Self::UnknownAsset(id) => write!(f, "unknown photo asset {id}"),
            Self::UnknownCollection(id) => write!(f, "unknown photo collection {id}"),
            Self::UnknownSharedAlbum(id) => write!(f, "unknown shared album {id}"),
            Self::InvalidImageData(m) => write!(f, "invalid image data: {m}"),
            Self::UnsupportedFormat(m) => write!(f, "unsupported image format: {m}"),
            Self::InvalidDimensions { width, height } => {
                write!(f, "invalid image dimensions {width}x{height}")
            }
        }
    }
}

impl std::error::Error for PhotoError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthorizationStatus {
    NotDetermined,
    Restricted,
    Denied,
    Authorized,
    Limited,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaType {
    Image,
    Video,
    Audio,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaSubtype {
    None,
    PhotoPanorama,
    PhotoHDR,
    PhotoLive,
    VideoStreamed,
    VideoHighFrameRate,
}

/// An image: width, height, and RGBA pixels, row-major.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UIImage {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

impl UIImage {
    pub fn new(width: u32, height: u32, pixels: Vec<u8>) -> Result<Self, PhotoError> {
        if width == 0 || height == 0 {
            return Err(PhotoError::InvalidDimensions { width, height });
        }
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(4))
            .ok_or(PhotoError::InvalidDimensions { width, height })?;
        if pixels.len() != expected {
            return Err(PhotoError::InvalidImageData(format!(
                "expected {expected} bytes for {width}x{height} RGBA, got {}",
                pixels.len()
            )));
        }
        Ok(Self {
            width,
            height,
            pixels,
        })
    }

    pub fn solid(width: u32, height: u32, rgba: [u8; 4]) -> Self {
        let mut pixels = Vec::with_capacity((width * height * 4) as usize);
        for _ in 0..(width * height) {
            pixels.extend_from_slice(&rgba);
        }
        Self {
            width,
            height,
            pixels,
        }
    }

    pub fn pixel(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let offset = ((y * self.width + x) * 4) as usize;
        Some([
            self.pixels[offset],
            self.pixels[offset + 1],
            self.pixels[offset + 2],
            self.pixels[offset + 3],
        ])
    }

    /// Encode as PNG bytes.
    pub fn png_data(&self) -> Vec<u8> {
        let buffer = image::ImageBuffer::<image::Rgba<u8>, Vec<u8>>::from_raw(
            self.width,
            self.height,
            self.pixels.clone(),
        )
        .expect("pixels were validated at construction");
        let mut out = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(buffer)
            .write_to(&mut out, image::ImageFormat::Png)
            .expect("PNG encoding of validated RGBA cannot fail");
        out.into_inner()
    }

    /// Decode PNG bytes. Any other format is a typed error.
    pub fn from_png(bytes: &[u8]) -> Result<Self, PhotoError> {
        if bytes.len() < 8 || &bytes[..8] != b"\x89PNG\r\n\x1a\n" {
            return Err(PhotoError::UnsupportedFormat(
                "from_png only accepts PNG data".to_string(),
            ));
        }
        let decoded = image::load_from_memory_with_format(bytes, image::ImageFormat::Png)
            .map_err(|e| PhotoError::InvalidImageData(e.to_string()))?;
        let rgba = decoded.to_rgba8();
        Ok(Self {
            width: rgba.width(),
            height: rgba.height(),
            pixels: rgba.into_raw(),
        })
    }

    /// JPEG decoding is not wired in: this returns a typed error
    /// instead of pretending the bytes decoded.
    pub fn from_jpeg(_bytes: &[u8]) -> Result<Self, PhotoError> {
        Err(PhotoError::UnsupportedFormat(
            "JPEG decoding is not implemented".to_string(),
        ))
    }
}

/// One library asset: metadata plus its image, when it has one.
#[derive(Debug, Clone)]
pub struct PHAsset {
    pub id: u64,
    pub media_type: MediaType,
    pub media_subtype: MediaSubtype,
    pub width: u32,
    pub height: u32,
    /// Seconds since 1970.
    pub creation_date: f64,
    pub image: Option<UIImage>,
    pub is_favorite: bool,
    pub is_hidden: bool,
}

impl PHAsset {
    pub fn is_image(&self) -> bool {
        self.media_type == MediaType::Image
    }

    pub fn is_video(&self) -> bool {
        self.media_type == MediaType::Video
    }
}

/// The photo library: authorization, fetch, save, delete.
pub struct PHPhotoLibrary {
    authorization: AuthorizationStatus,
    assets: Vec<PHAsset>,
    next_id: u64,
    change_observers: Vec<(u64, Box<dyn FnMut(&observers::PHChange)>)>,
    next_observer: u64,
    collections: Vec<collections::PHAssetCollection>,
    next_collection: u64,
    collection_lists: Vec<fetch::PHCollectionList>,
    next_collection_list: u64,
    shared_hub: Option<shared::SharedAlbumHub>,
    /// Local asset id to shared asset id, for assets pulled from
    /// a shared album; sync skips these so it never duplicates.
    shared_origins: HashMap<u64, u64>,
}

impl PHPhotoLibrary {
    pub fn new() -> Self {
        Self {
            authorization: AuthorizationStatus::NotDetermined,
            assets: Vec::new(),
            next_id: 1,
            change_observers: Vec::new(),
            next_observer: 1,
            collections: Vec::new(),
            next_collection: 1,
            collection_lists: Vec::new(),
            next_collection_list: 1,
            shared_hub: None,
            shared_origins: HashMap::new(),
        }
    }

    pub fn authorization_status(&self) -> AuthorizationStatus {
        self.authorization
    }

    /// Ask for access. In this runtime the request is granted;
    /// a denied state can be set with `deny_access` for tests.
    pub fn request_authorization(&mut self) -> AuthorizationStatus {
        if self.authorization == AuthorizationStatus::NotDetermined {
            self.authorization = AuthorizationStatus::Authorized;
        }
        self.authorization
    }

    pub fn deny_access(&mut self) {
        self.authorization = AuthorizationStatus::Denied;
    }

    fn require_authorized(&self) -> Result<(), PhotoError> {
        match self.authorization {
            AuthorizationStatus::Authorized | AuthorizationStatus::Limited => Ok(()),
            _ => Err(PhotoError::Unauthorized),
        }
    }

    pub fn fetch_assets(&self) -> Result<Vec<&PHAsset>, PhotoError> {
        self.require_authorized()?;
        Ok(self.assets.iter().collect())
    }

    pub fn fetch_assets_of_type(&self, media_type: MediaType) -> Result<Vec<&PHAsset>, PhotoError> {
        self.require_authorized()?;
        Ok(self
            .assets
            .iter()
            .filter(|a| a.media_type == media_type)
            .collect())
    }

    pub fn asset(&self, id: u64) -> Result<&PHAsset, PhotoError> {
        self.require_authorized()?;
        self.assets
            .iter()
            .find(|a| a.id == id)
            .ok_or(PhotoError::UnknownAsset(id))
    }

    pub fn save_image(&mut self, image: UIImage) -> Result<u64, PhotoError> {
        self.require_authorized()?;
        let id = self.next_id;
        self.next_id += 1;
        let (width, height) = (image.width, image.height);
        self.assets.push(PHAsset {
            id,
            media_type: MediaType::Image,
            media_subtype: MediaSubtype::None,
            width,
            height,
            creation_date: 1_700_000_000.0,
            image: Some(image),
            is_favorite: false,
            is_hidden: false,
        });
        self.notify_change(observers::PHChange {
            inserted: vec![id],
            removed: Vec::new(),
            changed: Vec::new(),
        });
        Ok(id)
    }

    pub fn save_video(&mut self, width: u32, height: u32) -> Result<u64, PhotoError> {
        self.require_authorized()?;
        let id = self.next_id;
        self.next_id += 1;
        self.assets.push(PHAsset {
            id,
            media_type: MediaType::Video,
            media_subtype: MediaSubtype::None,
            width,
            height,
            creation_date: 1_700_000_000.0,
            image: None,
            is_favorite: false,
            is_hidden: false,
        });
        self.notify_change(observers::PHChange {
            inserted: vec![id],
            removed: Vec::new(),
            changed: Vec::new(),
        });
        Ok(id)
    }

    pub fn delete_asset(&mut self, id: u64) -> Result<(), PhotoError> {
        self.require_authorized()?;
        let before = self.assets.len();
        self.assets.retain(|a| a.id != id);
        if self.assets.len() == before {
            return Err(PhotoError::UnknownAsset(id));
        }
        self.notify_change(observers::PHChange {
            inserted: Vec::new(),
            removed: vec![id],
            changed: Vec::new(),
        });
        Ok(())
    }

    /// Apply a change request to one asset: set its favorite
    /// and hidden flags, then notify change observers.
    pub fn apply_asset_change(
        &mut self,
        request: &requests::PHAssetChangeRequest,
    ) -> Result<(), PhotoError> {
        self.require_authorized()?;
        let asset = self
            .assets
            .iter_mut()
            .find(|a| a.id == request.asset_id)
            .ok_or(PhotoError::UnknownAsset(request.asset_id))?;
        if let Some(favorite) = request.favorite {
            asset.is_favorite = favorite;
        }
        if let Some(hidden) = request.hidden {
            asset.is_hidden = hidden;
        }
        self.notify_change(observers::PHChange {
            inserted: Vec::new(),
            removed: Vec::new(),
            changed: vec![request.asset_id],
        });
        Ok(())
    }

    pub fn asset_count(&self) -> usize {
        self.assets.len()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickerSourceType {
    PhotoLibrary,
    Camera,
    SavedPhotosAlbum,
}

/// What the picker hands back: the picked image, or a cancellation.
#[derive(Debug, Clone)]
pub enum PickerResult {
    Picked { image: UIImage, asset_id: Option<u64> },
    Cancelled,
}

/// Delegate callbacks, called synchronously by `present`.
pub trait PickerDelegate {
    fn did_finish_picking(&mut self, image: &UIImage);
    fn did_cancel(&mut self);
}

/// The image picker. `present` returns the canned 2x2 red test
/// image, the way a real picker returns the image the user chose.
pub struct UIImagePickerController {
    source_type: PickerSourceType,
    allows_editing: bool,
}

impl UIImagePickerController {
    pub fn new() -> Self {
        Self {
            source_type: PickerSourceType::PhotoLibrary,
            allows_editing: false,
        }
    }

    pub fn source_type(&self) -> PickerSourceType {
        self.source_type
    }

    pub fn set_source_type(&mut self, source_type: PickerSourceType) {
        self.source_type = source_type;
    }

    pub fn allows_editing(&self) -> bool {
        self.allows_editing
    }

    pub fn set_allows_editing(&mut self, allows: bool) {
        self.allows_editing = allows;
    }

    /// The test image the picker hands back: 2x2, solid red.
    pub fn test_image() -> UIImage {
        UIImage::solid(2, 2, [255, 0, 0, 255])
    }

    pub fn present(&self) -> PickerResult {
        PickerResult::Picked {
            image: Self::test_image(),
            asset_id: None,
        }
    }

    pub fn present_with_delegate(&self, delegate: &mut dyn PickerDelegate) {
        match self.present() {
            PickerResult::Picked { image, .. } => delegate.did_finish_picking(&image),
            PickerResult::Cancelled => delegate.did_cancel(),
        }
    }

    pub fn cancel_with_delegate(&self, delegate: &mut dyn PickerDelegate) {
        delegate.did_cancel();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct RecordingDelegate {
        picked: Vec<UIImage>,
        cancelled: u32,
    }

    impl RecordingDelegate {
        fn new() -> Self {
            Self {
                picked: Vec::new(),
                cancelled: 0,
            }
        }
    }

    impl PickerDelegate for RecordingDelegate {
        fn did_finish_picking(&mut self, image: &UIImage) {
            self.picked.push(image.clone());
        }

        fn did_cancel(&mut self) {
            self.cancelled += 1;
        }
    }

    #[test]
    fn fetch_requires_authorization() {
        let mut library = PHPhotoLibrary::new();
        assert_eq!(
            library.authorization_status(),
            AuthorizationStatus::NotDetermined
        );
        assert!(matches!(library.fetch_assets(), Err(PhotoError::Unauthorized)));
        assert_eq!(library.request_authorization(), AuthorizationStatus::Authorized);
        assert!(library.fetch_assets().unwrap().is_empty());
    }

    #[test]
    fn denied_library_stays_closed() {
        let mut library = PHPhotoLibrary::new();
        library.deny_access();
        assert!(matches!(library.fetch_assets(), Err(PhotoError::Unauthorized)));
        assert!(matches!(
            library.save_image(UIImage::solid(1, 1, [0, 0, 0, 255])),
            Err(PhotoError::Unauthorized)
        ));
    }

    #[test]
    fn save_and_fetch_image_round_trips() {
        let mut library = PHPhotoLibrary::new();
        library.request_authorization();
        let image = UIImage::solid(4, 3, [10, 20, 30, 255]);
        let id = library.save_image(image).unwrap();
        assert_eq!(library.asset_count(), 1);
        let asset = library.asset(id).unwrap();
        assert!(asset.is_image());
        assert_eq!(asset.width, 4);
        assert_eq!(asset.height, 3);
        let stored = asset.image.as_ref().unwrap();
        assert_eq!(stored.pixel(2, 1), Some([10, 20, 30, 255]));
        assert_eq!(library.fetch_assets().unwrap().len(), 1);
    }

    #[test]
    fn fetch_by_type_filters() {
        let mut library = PHPhotoLibrary::new();
        library.request_authorization();
        library.save_image(UIImage::solid(1, 1, [0, 0, 0, 255])).unwrap();
        library.save_video(1920, 1080).unwrap();
        library.save_image(UIImage::solid(1, 1, [0, 0, 0, 255])).unwrap();
        assert_eq!(library.fetch_assets_of_type(MediaType::Image).unwrap().len(), 2);
        assert_eq!(library.fetch_assets_of_type(MediaType::Video).unwrap().len(), 1);
        assert_eq!(library.fetch_assets_of_type(MediaType::Audio).unwrap().len(), 0);
    }

    #[test]
    fn delete_asset_removes_it() {
        let mut library = PHPhotoLibrary::new();
        library.request_authorization();
        let id = library.save_image(UIImage::solid(1, 1, [0, 0, 0, 255])).unwrap();
        library.delete_asset(id).unwrap();
        assert_eq!(library.asset_count(), 0);
        assert!(matches!(
            library.delete_asset(id),
            Err(PhotoError::UnknownAsset(_))
        ));
    }

    #[test]
    fn png_encode_decode_round_trips_pixels() {
        let image = UIImage::new(
            2,
            2,
            vec![
                255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 0, 255,
            ],
        )
        .unwrap();
        let bytes = image.png_data();
        assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
        let decoded = UIImage::from_png(&bytes).unwrap();
        assert_eq!(decoded, image);
    }

    #[test]
    fn non_png_bytes_are_a_typed_error() {
        assert!(matches!(
            UIImage::from_png(b"not a png"),
            Err(PhotoError::UnsupportedFormat(_))
        ));
        assert!(matches!(
            UIImage::from_jpeg(b"\xff\xd8\xff\xe0"),
            Err(PhotoError::UnsupportedFormat(_))
        ));
    }

    #[test]
    fn invalid_dimensions_rejected() {
        assert!(matches!(
            UIImage::new(0, 10, vec![]),
            Err(PhotoError::InvalidDimensions { .. })
        ));
        assert!(matches!(
            UIImage::new(2, 2, vec![0; 4]),
            Err(PhotoError::InvalidImageData(_))
        ));
        assert_eq!(UIImage::solid(1, 1, [1, 2, 3, 4]).pixel(5, 5), None);
    }

    #[test]
    fn picker_returns_test_image_and_calls_delegate() {
        let picker = UIImagePickerController::new();
        assert_eq!(picker.source_type(), PickerSourceType::PhotoLibrary);
        let result = picker.present();
        match result {
            PickerResult::Picked { image, .. } => {
                assert_eq!((image.width, image.height), (2, 2));
                assert_eq!(image.pixel(0, 0), Some([255, 0, 0, 255]));
            }
            PickerResult::Cancelled => panic!("picker should pick"),
        }
        let mut delegate = RecordingDelegate::new();
        picker.present_with_delegate(&mut delegate);
        assert_eq!(delegate.picked.len(), 1);
        assert_eq!(delegate.cancelled, 0);
        picker.cancel_with_delegate(&mut delegate);
        assert_eq!(delegate.cancelled, 1);
    }

    #[test]
    fn picker_source_type_is_settable() {
        let mut picker = UIImagePickerController::new();
        picker.set_source_type(PickerSourceType::Camera);
        picker.set_allows_editing(true);
        assert_eq!(picker.source_type(), PickerSourceType::Camera);
        assert!(picker.allows_editing());
    }
}
