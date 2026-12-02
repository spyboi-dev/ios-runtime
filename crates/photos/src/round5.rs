//! Photos round 5: asset resources, adjustment data, and
//! image requests at a target size.
//!
//! Round 3 names an asset's resources and hands their
//! bytes back. This round models the selection logic apps
//! actually run: `resources_for_asset5` derives the
//! resource set an asset carries (photo, full-size photo,
//! adjustment data when edited, paired video for live
//! photos, alternate photo for depth), and
//! `select_resource5` picks the one a request wants —
//! full-size for editing, the rendered photo for display,
//! adjustment data only when the format identifier matches
//! the editor asking.
//!
//! `AdjustmentData5` is the `PHAdjustmentData` round-trip:
//! format identifier, format version, and the opaque data
//! an editor wrote, encoded with a small header so a
//! later editor can tell whether it can continue the edit.
//! `ImageRequest5` is `PHImageManager.requestImage`:
//! a target size and content mode produce real resized
//! pixels (nearest neighbor over the asset's `UIImage`),
//! delivered degraded-first then final the way the real
//! manager calls back, with cancellation honored between
//! the two deliveries.

use crate::{MediaSubtype, MediaType, PHAsset, PHPhotoLibrary, PhotoError, UIImage};

/// Resource kinds (`PHAssetResourceType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResourceType5 {
    Photo,
    Video,
    Audio,
    AlternatePhoto,
    FullSizePhoto,
    FullSizeVideo,
    AdjustmentData,
    AdjustmentBasePhoto,
    PairedVideo,
    FullSizePairedVideo,
    AdjustmentBasePairedVideo,
    AdjustmentBaseVideo,
}

impl ResourceType5 {
    pub fn is_full_size(&self) -> bool {
        matches!(
            self,
            Self::FullSizePhoto | Self::FullSizeVideo | Self::FullSizePairedVideo
        )
    }
}

/// One resource of an asset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetResource5 {
    pub resource_type: ResourceType5,
    pub asset_id: u64,
    pub pixel_width: u32,
    pub pixel_height: u32,
    pub byte_size: usize,
    /// Uniform type identifier, e.g. `public.jpeg`.
    pub uti: String,
}

/// The resources an asset carries, derived from its media
/// type, subtype, and whether it has been edited.
pub fn resources_for_asset5(asset: &PHAsset, edited: bool) -> Vec<AssetResource5> {
    let mut out = Vec::new();
    let mut push = |resource_type: ResourceType5, uti: &str, byte_size: usize| {
        out.push(AssetResource5 {
            resource_type,
            asset_id: asset.id,
            pixel_width: asset.width,
            pixel_height: asset.height,
            byte_size,
            uti: uti.to_string(),
        });
    };
    let pixels = asset.width as usize * asset.height as usize * 4;
    match asset.media_type {
        MediaType::Image => {
            push(ResourceType5::Photo, "public.jpeg", pixels / 8);
            push(ResourceType5::FullSizePhoto, "public.jpeg", pixels / 6);
            if edited {
                push(ResourceType5::AdjustmentBasePhoto, "public.jpeg", pixels / 6);
                push(ResourceType5::AdjustmentData, "public.data", 512);
            }
            if asset.media_subtype == MediaSubtype::PhotoLive {
                push(ResourceType5::PairedVideo, "com.apple.quicktime-movie", pixels / 4);
                push(
                    ResourceType5::FullSizePairedVideo,
                    "com.apple.quicktime-movie",
                    pixels / 3,
                );
            }
            if asset.media_subtype == MediaSubtype::PhotoHDR {
                push(ResourceType5::AlternatePhoto, "public.jpeg", pixels / 8);
            }
        }
        MediaType::Video => {
            push(ResourceType5::Video, "com.apple.quicktime-movie", pixels / 2);
            push(
                ResourceType5::FullSizeVideo,
                "com.apple.quicktime-movie",
                pixels,
            );
            if edited {
                push(
                    ResourceType5::AdjustmentBaseVideo,
                    "com.apple.quicktime-movie",
                    pixels,
                );
                push(ResourceType5::AdjustmentData, "public.data", 512);
            }
        }
        MediaType::Audio => {
            push(ResourceType5::Audio, "public.audio", pixels / 16);
        }
    }
    out
}

/// What a resource request wants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResourcePurpose5 {
    /// Display: the rendered photo/video.
    Display,
    /// Editing: full-size base plus adjustment data.
    Editing,
    /// The paired video of a live photo.
    PairedVideo,
    /// Export: full-size rendered output.
    Export,
}

/// Select the resource for a purpose. Editing prefers the
/// adjustment base when present (the unedited original),
/// export prefers full-size, display prefers the rendered
/// resource.
pub fn select_resource5<'a>(
    resources: &'a [AssetResource5],
    purpose: ResourcePurpose5,
) -> Option<&'a AssetResource5> {
    let find = |types: &[ResourceType5]| {
        types
            .iter()
            .find_map(|t| resources.iter().find(|r| r.resource_type == *t))
    };
    match purpose {
        ResourcePurpose5::Display => find(&[ResourceType5::Photo, ResourceType5::Video]),
        ResourcePurpose5::Editing => find(&[
            ResourceType5::AdjustmentBasePhoto,
            ResourceType5::AdjustmentBaseVideo,
            ResourceType5::FullSizePhoto,
            ResourceType5::FullSizeVideo,
        ]),
        ResourcePurpose5::PairedVideo => find(&[
            ResourceType5::FullSizePairedVideo,
            ResourceType5::PairedVideo,
        ]),
        ResourcePurpose5::Export => find(&[
            ResourceType5::FullSizePhoto,
            ResourceType5::FullSizeVideo,
            ResourceType5::Photo,
            ResourceType5::Video,
        ]),
    }
}

/// `PHAdjustmentData`: who edited, in what format version,
/// and the opaque bytes the editor needs to resume.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdjustmentData5 {
    pub format_identifier: String,
    pub format_version: String,
    pub data: Vec<u8>,
}

impl AdjustmentData5 {
    /// Encode: identifier length, identifier, version
    /// length, version, then the data.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&(self.format_identifier.len() as u32).to_le_bytes());
        out.extend_from_slice(self.format_identifier.as_bytes());
        out.extend_from_slice(&(self.format_version.len() as u32).to_le_bytes());
        out.extend_from_slice(self.format_version.as_bytes());
        out.extend_from_slice(&self.data);
        out
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, PhotoError> {
        let read_str = |offset: usize| -> Result<(String, usize), PhotoError> {
            let len_bytes = bytes
                .get(offset..offset + 4)
                .ok_or(PhotoError::InvalidImageData("adjustment data truncated".to_string()))?;
            let len = u32::from_le_bytes(len_bytes.try_into().unwrap()) as usize;
            let text = bytes
                .get(offset + 4..offset + 4 + len)
                .ok_or(PhotoError::InvalidImageData("adjustment data truncated".to_string()))?;
            Ok((
                String::from_utf8_lossy(text).into_owned(),
                offset + 4 + len,
            ))
        };
        let (format_identifier, next) = read_str(0)?;
        let (format_version, next) = read_str(next)?;
        Ok(Self {
            format_identifier,
            format_version,
            data: bytes[next..].to_vec(),
        })
    }

    /// Whether an editor with this format identifier may
    /// continue the edit (the `canHandleAdjustmentData`
    /// check).
    pub fn can_be_handled_by(&self, format_identifier: &str) -> bool {
        self.format_identifier == format_identifier
    }
}

/// How a requested image fits its target size
/// (`PHImageContentMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentMode5 {
    AspectFit,
    AspectFill,
}

/// One delivery from an image request.
#[derive(Debug, Clone, PartialEq)]
pub struct ImageDelivery5 {
    pub image: UIImage,
    /// Degraded deliveries are fast previews; the final
    /// delivery is full quality.
    pub is_degraded: bool,
    pub is_cancelled: bool,
}

/// The output size for a source size under a content mode:
/// fit scales inside the target, fill scales to cover it
/// (the manager returns the covered size; cropping to the
/// target happens in `request_image5`).
pub fn fitted_size5(
    source: (u32, u32),
    target: (u32, u32),
    mode: ContentMode5,
) -> (u32, u32) {
    let (sw, sh) = (source.0 as f64, source.1 as f64);
    let (tw, th) = (target.0 as f64, target.1 as f64);
    if sw == 0.0 || sh == 0.0 || tw == 0.0 || th == 0.0 {
        return target;
    }
    let scale = match mode {
        ContentMode5::AspectFit => (tw / sw).min(th / sh),
        ContentMode5::AspectFill => (tw / sw).max(th / sh),
    };
    (
        (sw * scale).round().max(1.0) as u32,
        (sh * scale).round().max(1.0) as u32,
    )
}

/// Resize with nearest neighbor. `UIImage` pixels are
/// RGBA row-major.
pub fn resize_nearest5(image: &UIImage, width: u32, height: u32) -> UIImage {
    let mut pixels = vec![0u8; width as usize * height as usize * 4];
    for y in 0..height {
        let sy = (y as u64 * image.height as u64 / height.max(1) as u64) as u32;
        for x in 0..width {
            let sx = (x as u64 * image.width as u64 / width.max(1) as u64) as u32;
            let src = image.pixel(sx.min(image.width - 1), sy.min(image.height - 1));
            if let Some(px) = src {
                let off = (y as usize * width as usize + x as usize) * 4;
                pixels[off..off + 4].copy_from_slice(&px);
            }
        }
    }
    UIImage::new(width, height, pixels).unwrap_or_else(|_| UIImage::solid(width, height, [0, 0, 0, 255]))
}

/// Crop the center of an image to `width`×`height`.
pub fn crop_center5(image: &UIImage, width: u32, height: u32) -> UIImage {
    let x0 = image.width.saturating_sub(width) / 2;
    let y0 = image.height.saturating_sub(height) / 2;
    let mut pixels = vec![0u8; width as usize * height as usize * 4];
    for y in 0..height {
        for x in 0..width {
            if let Some(px) = image.pixel(x0 + x, y0 + y) {
                let off = (y as usize * width as usize + x as usize) * 4;
                pixels[off..off + 4].copy_from_slice(&px);
            }
        }
    }
    UIImage::new(width, height, pixels).unwrap_or_else(|_| UIImage::solid(width, height, [0, 0, 0, 255]))
}

/// `PHImageManager.requestImage`: delivers a degraded
/// preview first (half-size fit), then the final image at
/// the fitted size (fill crops to the target). Cancelling
/// after the degraded delivery stops the final one.
pub fn request_image5(
    library: &PHPhotoLibrary,
    asset_id: u64,
    target: (u32, u32),
    mode: ContentMode5,
    cancel_after_degraded: bool,
) -> Result<Vec<ImageDelivery5>, PhotoError> {
    let asset = library.asset(asset_id)?;
    let source = asset
        .image
        .as_ref()
        .ok_or_else(|| PhotoError::InvalidImageData("asset has no image".to_string()))?;
    let mut deliveries = Vec::new();
    let degraded_size = fitted_size5(
        (source.width, source.height),
        (target.0 / 2, target.1 / 2),
        ContentMode5::AspectFit,
    );
    deliveries.push(ImageDelivery5 {
        image: resize_nearest5(source, degraded_size.0, degraded_size.1),
        is_degraded: true,
        is_cancelled: false,
    });
    if cancel_after_degraded {
        deliveries.push(ImageDelivery5 {
            image: resize_nearest5(source, degraded_size.0, degraded_size.1),
            is_degraded: true,
            is_cancelled: true,
        });
        return Ok(deliveries);
    }
    let fitted = fitted_size5((source.width, source.height), target, mode);
    let resized = resize_nearest5(source, fitted.0, fitted.1);
    let final_image = match mode {
        ContentMode5::AspectFit => resized,
        ContentMode5::AspectFill => crop_center5(&resized, target.0, target.1),
    };
    deliveries.push(ImageDelivery5 {
        image: final_image,
        is_degraded: false,
        is_cancelled: false,
    });
    Ok(deliveries)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asset(media_type: MediaType, subtype: MediaSubtype) -> PHAsset {
        PHAsset {
            id: 7,
            media_type,
            media_subtype: subtype,
            width: 4000,
            height: 3000,
            creation_date: 0.0,
            image: None,
            is_favorite: false,
            is_hidden: false,
        }
    }

    #[test]
    fn resources_derive_from_asset_shape() {
        let plain = resources_for_asset5(&asset(MediaType::Image, MediaSubtype::None), false);
        assert_eq!(plain.len(), 2);
        let edited = resources_for_asset5(&asset(MediaType::Image, MediaSubtype::None), true);
        assert_eq!(edited.len(), 4);
        assert!(edited.iter().any(|r| r.resource_type == ResourceType5::AdjustmentData));
        let live = resources_for_asset5(&asset(MediaType::Image, MediaSubtype::PhotoLive), false);
        assert!(live.iter().any(|r| r.resource_type == ResourceType5::PairedVideo));
        let video = resources_for_asset5(&asset(MediaType::Video, MediaSubtype::None), false);
        assert_eq!(video.len(), 2);

        let display = select_resource5(&edited, ResourcePurpose5::Display).unwrap();
        assert_eq!(display.resource_type, ResourceType5::Photo);
        let editing = select_resource5(&edited, ResourcePurpose5::Editing).unwrap();
        assert_eq!(editing.resource_type, ResourceType5::AdjustmentBasePhoto);
        let export = select_resource5(&edited, ResourcePurpose5::Export).unwrap();
        assert_eq!(export.resource_type, ResourceType5::FullSizePhoto);
        assert!(select_resource5(&plain, ResourcePurpose5::PairedVideo).is_none());
    }

    #[test]
    fn adjustment_data_round_trips() {
        let data = AdjustmentData5 {
            format_identifier: "com.example.editor".to_string(),
            format_version: "1.2".to_string(),
            data: vec![1, 2, 3, 4, 5],
        };
        let decoded = AdjustmentData5::decode(&data.encode()).unwrap();
        assert_eq!(decoded, data);
        assert!(decoded.can_be_handled_by("com.example.editor"));
        assert!(!decoded.can_be_handled_by("com.other.editor"));
        assert!(AdjustmentData5::decode(&[0, 1]).is_err());
    }

    #[test]
    fn fitted_sizes_match_content_modes() {
        assert_eq!(fitted_size5((4000, 3000), (100, 100), ContentMode5::AspectFit), (100, 75));
        assert_eq!(fitted_size5((4000, 3000), (100, 100), ContentMode5::AspectFill), (133, 100));
        assert_eq!(fitted_size5((3000, 4000), (100, 100), ContentMode5::AspectFit), (75, 100));
    }

    #[test]
    fn image_request_delivers_degraded_then_final() {
        let mut library = PHPhotoLibrary::new();
        library.request_authorization();
        let mut pixels = vec![0u8; 8 * 4 * 4];
        for i in 0..8 * 4 {
            pixels[i * 4] = (i * 8) as u8;
            pixels[i * 4 + 3] = 255;
        }
        let id = library.save_image(UIImage::new(8, 4, pixels).unwrap()).unwrap();
        let deliveries = request_image5(&library, id, (4, 4), ContentMode5::AspectFill, false).unwrap();
        assert_eq!(deliveries.len(), 2);
        assert!(deliveries[0].is_degraded);
        assert!(!deliveries[1].is_degraded);
        assert_eq!((deliveries[1].image.width, deliveries[1].image.height), (4, 4));
        // Fill crops the center: source x range 2..6 of the
        // 8-wide source scaled to 8x4.
        assert_eq!(deliveries[1].image.pixel(0, 0).unwrap()[0], 16);

        let cancelled = request_image5(&library, id, (4, 4), ContentMode5::AspectFit, true).unwrap();
        assert_eq!(cancelled.len(), 2);
        assert!(cancelled[1].is_cancelled);
    }
}
