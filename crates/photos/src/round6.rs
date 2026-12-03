//! Round 6: edit sessions with adjustment data versioning.
//!
//! A `PHContentEditingOutput` carries the edited image and
//! an adjustment data blob the editor writes for itself.
//! Later, the same editor (matched by format identifier)
//! can read the blob back, re-apply the edits to the
//! original, or revert to the original. An editor that
//! does not recognize the format identifier cannot revert:
//! the edit is opaque to it.
//!
//! This round gives the blob a real payload: the recorded
//! transform list, encoded with a version byte. Version 1
//! holds crop, rotate, and flip opcodes. Decoding refuses
//! unknown versions and opcodes, truncated parameters, and
//! trailing bytes, so a blob from a newer editor fails
//! closed instead of half-applying.
//!
//! `EditSession6` stacks sessions: editing an already
//! edited asset records a second adjustment layer, and
//! reverting peels one layer at a time back to the
//! original pixels. Each layer's output is produced by
//! running its transforms over the previous layer's image
//! with the real pixel pipeline, so reverting is verified
//! by comparing pixels, not by trusting a flag.

use crate::editing::{apply_edit, EditTransform};
use crate::round5::AdjustmentData5;
use crate::{PhotoError, UIImage};

/// The adjustment data payload version this round writes.
pub const ADJUSTMENT_VERSION6: u8 = 1;

const OP_CROP6: u8 = 1;
const OP_ROTATE6: u8 = 2;
const OP_FLIP_H6: u8 = 3;
const OP_FLIP_V6: u8 = 4;

fn adj_err(msg: &str) -> PhotoError {
    PhotoError::InvalidImageData(msg.to_string())
}

/// Encode a transform list as a versioned adjustment
/// payload: version byte, transform count (u16 LE), then
/// opcode-tagged parameters.
pub fn encode_transforms6(transforms: &[EditTransform]) -> Vec<u8> {
    let mut out = vec![ADJUSTMENT_VERSION6];
    out.extend_from_slice(&(transforms.len() as u16).to_le_bytes());
    for t in transforms {
        match t {
            EditTransform::Crop {
                x,
                y,
                width,
                height,
            } => {
                out.push(OP_CROP6);
                for v in [x, y, width, height] {
                    out.extend_from_slice(&v.to_le_bytes());
                }
            }
            EditTransform::Rotate { quarter_turns } => {
                out.push(OP_ROTATE6);
                out.extend_from_slice(&quarter_turns.to_le_bytes());
            }
            EditTransform::FlipHorizontal => out.push(OP_FLIP_H6),
            EditTransform::FlipVertical => out.push(OP_FLIP_V6),
        }
    }
    out
}

/// Decode a versioned adjustment payload. Unknown
/// versions, unknown opcodes, truncated parameters, and
/// trailing bytes are refused.
pub fn decode_transforms6(data: &[u8]) -> Result<Vec<EditTransform>, PhotoError> {
    let version = *data.first().ok_or_else(|| adj_err("adjustment payload is empty"))?;
    if version != ADJUSTMENT_VERSION6 {
        return Err(PhotoError::UnsupportedFormat(format!(
            "adjustment payload version {version}"
        )));
    }
    let count_bytes = data
        .get(1..3)
        .ok_or_else(|| adj_err("adjustment payload truncated at count"))?;
    let count = u16::from_le_bytes(count_bytes.try_into().unwrap()) as usize;
    let mut pos = 3;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let op = *data
            .get(pos)
            .ok_or_else(|| adj_err("adjustment payload truncated at opcode"))?;
        pos += 1;
        match op {
            OP_CROP6 => {
                let mut vals = [0u32; 4];
                for v in vals.iter_mut() {
                    let bytes = data
                        .get(pos..pos + 4)
                        .ok_or_else(|| adj_err("adjustment crop parameters truncated"))?;
                    *v = u32::from_le_bytes(bytes.try_into().unwrap());
                    pos += 4;
                }
                out.push(EditTransform::Crop {
                    x: vals[0],
                    y: vals[1],
                    width: vals[2],
                    height: vals[3],
                });
            }
            OP_ROTATE6 => {
                let bytes = data
                    .get(pos..pos + 4)
                    .ok_or_else(|| adj_err("adjustment rotate parameter truncated"))?;
                out.push(EditTransform::Rotate {
                    quarter_turns: i32::from_le_bytes(bytes.try_into().unwrap()),
                });
                pos += 4;
            }
            OP_FLIP_H6 => out.push(EditTransform::FlipHorizontal),
            OP_FLIP_V6 => out.push(EditTransform::FlipVertical),
            other => {
                return Err(PhotoError::UnsupportedFormat(format!(
                    "adjustment opcode {other}"
                )))
            }
        }
    }
    if pos != data.len() {
        return Err(adj_err("adjustment payload holds trailing bytes"));
    }
    Ok(out)
}

/// Build the adjustment data for one edit layer.
pub fn adjustment_data6(
    format_identifier: &str,
    transforms: &[EditTransform],
) -> AdjustmentData5 {
    AdjustmentData5 {
        format_identifier: format_identifier.to_string(),
        format_version: ADJUSTMENT_VERSION6.to_string(),
        data: encode_transforms6(transforms),
    }
}

/// One committed edit layer: the transforms, the image
/// they produced, and the adjustment data describing them.
#[derive(Debug, Clone)]
pub struct EditLayer6 {
    pub transforms: Vec<EditTransform>,
    pub image: UIImage,
    pub adjustment: AdjustmentData5,
}

/// A stacked edit session over one original image. Layers
/// apply in order; reverting peels the newest layer.
#[derive(Debug, Clone)]
pub struct EditSession6 {
    original: UIImage,
    layers: Vec<EditLayer6>,
}

impl EditSession6 {
    pub fn new(original: UIImage) -> Self {
        Self {
            original,
            layers: Vec::new(),
        }
    }

    pub fn original(&self) -> &UIImage {
        &self.original
    }

    /// The current image: the newest layer's output, or
    /// the original when no layer is committed.
    pub fn current(&self) -> &UIImage {
        self.layers
            .last()
            .map(|l| &l.image)
            .unwrap_or(&self.original)
    }

    pub fn layer_count6(&self) -> usize {
        self.layers.len()
    }

    pub fn layers6(&self) -> &[EditLayer6] {
        &self.layers
    }

    /// Commit one edit layer: run the transforms over the
    /// current image and record the adjustment data. An
    /// empty transform list is refused; a no-op layer
    /// would make revert meaningless.
    pub fn commit6(
        &mut self,
        format_identifier: &str,
        transforms: &[EditTransform],
    ) -> Result<&UIImage, PhotoError> {
        if transforms.is_empty() {
            return Err(adj_err("edit layer holds no transforms"));
        }
        let image = apply_edit(self.current(), transforms)?;
        self.layers.push(EditLayer6 {
            transforms: transforms.to_vec(),
            image,
            adjustment: adjustment_data6(format_identifier, transforms),
        });
        Ok(self.current())
    }

    /// Whether an editor may revert the newest layer: the
    /// layer's adjustment format identifier must match the
    /// editor's, the `canHandleAdjustmentData` rule.
    pub fn can_revert6(&self, format_identifier: &str) -> bool {
        self.layers
            .last()
            .map(|l| l.adjustment.can_be_handled_by(format_identifier))
            .unwrap_or(false)
    }

    /// Revert the newest layer, returning the image it
    /// exposed. Refused when the editor does not recognize
    /// the layer's format, or when no layer exists.
    pub fn revert6(&mut self, format_identifier: &str) -> Result<&UIImage, PhotoError> {
        let Some(layer) = self.layers.last() else {
            return Err(adj_err("no edit layer to revert"));
        };
        if !layer.adjustment.can_be_handled_by(format_identifier) {
            return Err(PhotoError::UnsupportedFormat(format!(
                "adjustment format {} is not handled by {format_identifier}",
                layer.adjustment.format_identifier
            )));
        }
        self.layers.pop();
        Ok(self.current())
    }

    /// Revert every layer the editor recognizes, stopping
    /// at the first foreign layer. Returns how many layers
    /// were reverted.
    pub fn revert_all6(&mut self, format_identifier: &str) -> usize {
        let mut reverted = 0;
        while self.can_revert6(format_identifier) {
            self.layers.pop();
            reverted += 1;
        }
        reverted
    }
}

/// Re-apply an adjustment blob to an original image: the
/// path an editor takes when reopening an edited asset.
/// The blob's format identifier must match the editor's,
/// and its payload must decode.
pub fn reapply_adjustment6(
    original: &UIImage,
    adjustment: &AdjustmentData5,
    format_identifier: &str,
) -> Result<UIImage, PhotoError> {
    if !adjustment.can_be_handled_by(format_identifier) {
        return Err(PhotoError::UnsupportedFormat(format!(
            "adjustment format {} is not handled by {format_identifier}",
            adjustment.format_identifier
        )));
    }
    let transforms = decode_transforms6(&adjustment.data)?;
    apply_edit(original, &transforms)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_image() -> UIImage {
        // 4x2: distinct pixels so transforms are visible.
        let mut pixels = Vec::new();
        for i in 0..8u8 {
            pixels.extend_from_slice(&[i * 30, 255 - i * 30, i * 10, 255]);
        }
        UIImage::new(4, 2, pixels).unwrap()
    }

    #[test]
    fn transform_payload_round_trips() {
        let transforms = vec![
            EditTransform::Crop {
                x: 1,
                y: 0,
                width: 2,
                height: 2,
            },
            EditTransform::Rotate { quarter_turns: -1 },
            EditTransform::FlipHorizontal,
            EditTransform::FlipVertical,
        ];
        let encoded = encode_transforms6(&transforms);
        assert_eq!(decode_transforms6(&encoded).unwrap(), transforms);
        assert_eq!(decode_transforms6(&encode_transforms6(&[])).unwrap().len(), 0);
    }

    #[test]
    fn payload_refuses_unknown_version_opcode_and_trailing() {
        let mut encoded = encode_transforms6(&[EditTransform::FlipHorizontal]);
        encoded[0] = 99;
        assert!(matches!(
            decode_transforms6(&encoded),
            Err(PhotoError::UnsupportedFormat(_))
        ));
        let mut encoded = encode_transforms6(&[EditTransform::FlipHorizontal]);
        encoded[3] = 77;
        assert!(matches!(
            decode_transforms6(&encoded),
            Err(PhotoError::UnsupportedFormat(_))
        ));
        let mut encoded = encode_transforms6(&[EditTransform::FlipHorizontal]);
        encoded.push(0);
        assert!(decode_transforms6(&encoded).is_err());
        let encoded = encode_transforms6(&[EditTransform::Crop {
            x: 0,
            y: 0,
            width: 1,
            height: 1,
        }]);
        assert!(decode_transforms6(&encoded[..encoded.len() - 2]).is_err());
    }

    #[test]
    fn session_commit_and_revert_restores_pixels() {
        let original = test_image();
        let mut session = EditSession6::new(original.clone());
        let edited = session
            .commit6("com.example.editor", &[EditTransform::FlipHorizontal])
            .unwrap()
            .clone();
        assert_ne!(edited.pixels, original.pixels);
        assert_eq!(session.layer_count6(), 1);
        let reverted = session.revert6("com.example.editor").unwrap().clone();
        assert_eq!(reverted.pixels, original.pixels);
        assert_eq!(session.layer_count6(), 0);
        assert!(session.revert6("com.example.editor").is_err());
    }

    #[test]
    fn foreign_editor_cannot_revert() {
        let mut session = EditSession6::new(test_image());
        session
            .commit6("com.example.editor", &[EditTransform::FlipVertical])
            .unwrap();
        assert!(!session.can_revert6("com.other.editor"));
        assert!(matches!(
            session.revert6("com.other.editor"),
            Err(PhotoError::UnsupportedFormat(_))
        ));
        assert_eq!(session.layer_count6(), 1);
    }

    #[test]
    fn stacked_layers_revert_in_order() {
        let original = test_image();
        let mut session = EditSession6::new(original.clone());
        session
            .commit6(
                "com.example.editor",
                &[EditTransform::Crop {
                    x: 0,
                    y: 0,
                    width: 2,
                    height: 2,
                }],
            )
            .unwrap();
        let after_first = session.current().clone();
        session
            .commit6("com.example.editor", &[EditTransform::Rotate { quarter_turns: 1 }])
            .unwrap();
        assert_eq!(session.layer_count6(), 2);
        let mid = session.revert6("com.example.editor").unwrap().clone();
        assert_eq!(mid.pixels, after_first.pixels);
        assert_eq!(session.revert_all6("com.example.editor"), 1);
        assert_eq!(session.current().pixels, original.pixels);
    }

    #[test]
    fn reapply_adjustment_reproduces_the_edit() {
        let original = test_image();
        let transforms = vec![
            EditTransform::Rotate { quarter_turns: 1 },
            EditTransform::FlipHorizontal,
        ];
        let adjustment = adjustment_data6("com.example.editor", &transforms);
        // Round-trip through the AdjustmentData5 wire form.
        let decoded = AdjustmentData5::decode(&adjustment.encode()).unwrap();
        let reapplied = reapply_adjustment6(&original, &decoded, "com.example.editor").unwrap();
        let direct = apply_edit(&original, &transforms).unwrap();
        assert_eq!(reapplied.pixels, direct.pixels);
        assert_eq!((reapplied.width, reapplied.height), (2, 4));
        assert!(reapply_adjustment6(&original, &decoded, "com.other.editor").is_err());
    }

    #[test]
    fn empty_layer_is_refused() {
        let mut session = EditSession6::new(test_image());
        assert!(session.commit6("com.example.editor", &[]).is_err());
        assert_eq!(session.layer_count6(), 0);
    }
}
