//! Asset editing: crop, rotate, and flip applied to real pixels.
//!
//! `PHContentEditingInput` hands an editor the asset's image;
//! the editor records transforms, and `PHContentEditingOutput`
//! holds the edited image. The transforms run on the RGBA pixels
//! themselves — a crop returns the cropped pixels, a rotation
//! moves them — so an edit is verifiable by reading the result
//! back, not by trusting a flag.

use crate::{PHAsset, PHPhotoLibrary, PhotoError, UIImage};

/// One edit step. Crop coordinates are in pixels from the top
/// left; rotate counts quarter turns clockwise.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditTransform {
    Crop {
        x: u32,
        y: u32,
        width: u32,
        height: u32,
    },
    Rotate {
        quarter_turns: i32,
    },
    FlipHorizontal,
    FlipVertical,
}

/// Apply transforms in order, returning the edited image.
pub fn apply_edit(image: &UIImage, transforms: &[EditTransform]) -> Result<UIImage, PhotoError> {
    let mut current = image.clone();
    for transform in transforms {
        current = apply_one(&current, *transform)?;
    }
    Ok(current)
}

fn apply_one(image: &UIImage, transform: EditTransform) -> Result<UIImage, PhotoError> {
    match transform {
        EditTransform::Crop {
            x,
            y,
            width,
            height,
        } => {
            if width == 0
                || height == 0
                || x.checked_add(width).map_or(true, |end| end > image.width)
                || y.checked_add(height).map_or(true, |end| end > image.height)
            {
                return Err(PhotoError::InvalidDimensions { width, height });
            }
            let mut pixels = Vec::with_capacity((width * height * 4) as usize);
            for row in y..y + height {
                for col in x..x + width {
                    let src = ((row * image.width + col) * 4) as usize;
                    pixels.extend_from_slice(&image.pixels[src..src + 4]);
                }
            }
            UIImage::new(width, height, pixels)
        }
        EditTransform::Rotate { quarter_turns } => {
            let turns = quarter_turns.rem_euclid(4);
            if turns == 0 {
                return Ok(image.clone());
            }
            let (new_width, new_height) = if turns % 2 == 1 {
                (image.height, image.width)
            } else {
                (image.width, image.height)
            };
            let mut pixels = vec![0u8; (new_width * new_height * 4) as usize];
            for y in 0..image.height {
                for x in 0..image.width {
                    let src = ((y * image.width + x) * 4) as usize;
                    let (nx, ny) = match turns {
                        // 90 degrees clockwise.
                        1 => (image.height - 1 - y, x),
                        // 180 degrees.
                        2 => (image.width - 1 - x, image.height - 1 - y),
                        // 270 degrees clockwise.
                        _ => (y, image.width - 1 - x),
                    };
                    let dst = ((ny * new_width + nx) * 4) as usize;
                    pixels[dst..dst + 4].copy_from_slice(&image.pixels[src..src + 4]);
                }
            }
            UIImage::new(new_width, new_height, pixels)
        }
        EditTransform::FlipHorizontal => {
            let mut pixels = image.pixels.clone();
            for y in 0..image.height {
                for x in 0..image.width / 2 {
                    let left = ((y * image.width + x) * 4) as usize;
                    let right = ((y * image.width + (image.width - 1 - x)) * 4) as usize;
                    for i in 0..4 {
                        pixels.swap(left + i, right + i);
                    }
                }
            }
            UIImage::new(image.width, image.height, pixels)
        }
        EditTransform::FlipVertical => {
            let mut pixels = image.pixels.clone();
            for y in 0..image.height / 2 {
                for x in 0..image.width {
                    let top = ((y * image.width + x) * 4) as usize;
                    let bottom = (((image.height - 1 - y) * image.width + x) * 4) as usize;
                    for i in 0..4 {
                        pixels.swap(top + i, bottom + i);
                    }
                }
            }
            UIImage::new(image.width, image.height, pixels)
        }
    }
}

/// The result of an edit session: the edited image plus a
/// description of what was done, stored as adjustment data.
#[derive(Debug, Clone)]
pub struct PHContentEditingOutput {
    pub image: UIImage,
    pub adjustment_data: String,
}

impl PHAsset {
    /// Edit this asset's image without touching the library.
    /// Video assets have no image and cannot be edited this way.
    pub fn edit(&self, transforms: &[EditTransform]) -> Result<PHContentEditingOutput, PhotoError> {
        let image = self
            .image
            .as_ref()
            .ok_or_else(|| PhotoError::InvalidImageData("asset has no image to edit".to_string()))?;
        let edited = apply_edit(image, transforms)?;
        Ok(PHContentEditingOutput {
            image: edited,
            adjustment_data: format!("{} transform(s)", transforms.len()),
        })
    }
}

impl PHPhotoLibrary {
    /// Edit an asset in place: the library stores the edited
    /// image and notifies change observers. Returns the edited
    /// image.
    pub fn edit_asset(
        &mut self,
        id: u64,
        transforms: &[EditTransform],
    ) -> Result<UIImage, PhotoError> {
        self.require_authorized()?;
        let asset = self
            .assets
            .iter_mut()
            .find(|a| a.id == id)
            .ok_or(PhotoError::UnknownAsset(id))?;
        let output = asset.edit(transforms)?;
        let (width, height) = (output.image.width, output.image.height);
        asset.image = Some(output.image.clone());
        asset.width = width;
        asset.height = height;
        self.notify_change(crate::observers::PHChange {
            inserted: Vec::new(),
            removed: Vec::new(),
            changed: vec![id],
        });
        Ok(output.image)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn four_by_four() -> UIImage {
        // Pixel (x, y) holds [x, y, 0, 255] so every move is visible.
        let mut pixels = Vec::new();
        for y in 0..4u8 {
            for x in 0..4u8 {
                pixels.extend_from_slice(&[x, y, 0, 255]);
            }
        }
        UIImage::new(4, 4, pixels).unwrap()
    }

    #[test]
    fn crop_returns_the_cropped_pixels() {
        let image = four_by_four();
        let cropped = apply_edit(
            &image,
            &[EditTransform::Crop {
                x: 1,
                y: 1,
                width: 2,
                height: 2,
            }],
        )
        .unwrap();
        assert_eq!((cropped.width, cropped.height), (2, 2));
        assert_eq!(cropped.pixel(0, 0), Some([1, 1, 0, 255]));
        assert_eq!(cropped.pixel(1, 1), Some([2, 2, 0, 255]));
    }

    #[test]
    fn crop_outside_the_image_is_an_error() {
        let image = four_by_four();
        assert!(matches!(
            apply_edit(
                &image,
                &[EditTransform::Crop {
                    x: 3,
                    y: 0,
                    width: 2,
                    height: 2
                }]
            ),
            Err(PhotoError::InvalidDimensions { .. })
        ));
        assert!(matches!(
            apply_edit(
                &image,
                &[EditTransform::Crop {
                    x: 0,
                    y: 0,
                    width: 0,
                    height: 2
                }]
            ),
            Err(PhotoError::InvalidDimensions { .. })
        ));
    }

    #[test]
    fn rotate_90_moves_pixels_clockwise() {
        let image = four_by_four();
        let rotated = apply_edit(&image, &[EditTransform::Rotate { quarter_turns: 1 }]).unwrap();
        assert_eq!((rotated.width, rotated.height), (4, 4));
        // Top-left of the rotated image was bottom-left before.
        assert_eq!(rotated.pixel(0, 0), Some([0, 3, 0, 255]));
        // Top-right was top-left.
        assert_eq!(rotated.pixel(3, 0), Some([0, 0, 0, 255]));
        // Four quarter turns is the original.
        let back = apply_edit(&image, &[EditTransform::Rotate { quarter_turns: 4 }]).unwrap();
        assert_eq!(back, image);
    }

    #[test]
    fn rotate_180_and_flip_round_trip() {
        let image = four_by_four();
        let twice = apply_edit(
            &image,
            &[
                EditTransform::FlipHorizontal,
                EditTransform::FlipHorizontal,
            ],
        )
        .unwrap();
        assert_eq!(twice, image);
        let rotated = apply_edit(&image, &[EditTransform::Rotate { quarter_turns: 2 }]).unwrap();
        assert_eq!(rotated.pixel(0, 0), Some([3, 3, 0, 255]));
        assert_eq!(rotated.pixel(3, 3), Some([0, 0, 0, 255]));
    }

    #[test]
    fn flip_vertical_moves_rows() {
        let image = four_by_four();
        let flipped = apply_edit(&image, &[EditTransform::FlipVertical]).unwrap();
        assert_eq!(flipped.pixel(0, 0), Some([0, 3, 0, 255]));
        assert_eq!(flipped.pixel(0, 3), Some([0, 0, 0, 255]));
    }

    #[test]
    fn library_edit_replaces_the_asset_and_notifies() {
        let mut library = PHPhotoLibrary::new();
        library.request_authorization();
        let id = library.save_image(four_by_four()).unwrap();
        let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let seen_in = std::rc::Rc::clone(&seen);
        library.register_change_observer(Box::new(move |change| {
            seen_in.borrow_mut().extend_from_slice(&change.changed);
        }));
        let edited = library
            .edit_asset(
                id,
                &[EditTransform::Crop {
                    x: 0,
                    y: 0,
                    width: 2,
                    height: 2,
                }],
            )
            .unwrap();
        assert_eq!((edited.width, edited.height), (2, 2));
        let asset = library.asset(id).unwrap();
        assert_eq!((asset.width, asset.height), (2, 2));
        assert_eq!(*seen.borrow(), vec![id]);
    }
}
