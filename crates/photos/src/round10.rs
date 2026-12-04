//! Photos round 10: edit-session undo stacking.
//!
//! Round 6 stacks committed edit layers and reverts
//! them one at a time, but reverting destroys the
//! layer: there is no way back. A real editor session
//! (`PHContentEditingInput` in, `PHContentEditingOutput`
//! out) keeps an undo stack with a cursor. Undo steps
//! the cursor back without discarding the layer, redo
//! steps it forward, and a fresh edit made after
//! undoing truncates the redo branch — the standard
//! linear-history rule. Reverting to the original is
//! undoing every layer at once, and because the layers
//! survive, redo can still reapply them; only an
//! explicit discard (the session form of
//! `PHAssetChangeRequest.revertAssetContentToOriginal`)
//! throws the stack away.
//!
//! `UndoEditSession10` is that session. Layers are the
//! round 6 `EditLayer6` values, produced by the real
//! pixel pipeline, so undo and redo are verified by
//! comparing pixels. The `canHandleAdjustmentData`
//! rule from round 6 gates every cursor move: an
//! editor may only undo or redo layers written in its
//! own adjustment format, and a multi-layer move
//! (undo-all, revert-to-original) is atomic — if any
//! applied layer is foreign, nothing moves.
//!
//! Two more session rules ride on the stack. Edit
//! grouping folds a burst of pushes (a slider drag, a
//! multi-step filter) into one undo step: pushes
//! inside a group update a preview image and commit
//! as a single layer when the group ends, and undoing
//! with a group open cancels the preview. A bounded
//! undo depth folds the oldest layer into the base
//! image when the stack grows past the limit, so undo
//! stops at the folded base instead of the true
//! original — the way `NSUndoManager` levels of undo
//! behave. Flattening the applied layers back into one
//! `AdjustmentData5` reproduces the current image from
//! the base exactly, which `verify10` proves through
//! the round 6 reapply path.

use crate::editing::{apply_edit, EditTransform, PHContentEditingOutput};
use crate::round5::AdjustmentData5;
use crate::round6::{adjustment_data6, decode_transforms6, reapply_adjustment6, EditLayer6};
use crate::{PHAsset, PhotoError, UIImage};

/// Default undo depth for `bounded10` sessions.
pub const DEFAULT_MAX_UNDO_DEPTH10: usize = 32;

fn session_err(msg: &str) -> PhotoError {
    PhotoError::InvalidImageData(msg.to_string())
}

fn foreign_err(layer: &EditLayer6, format_identifier: &str) -> PhotoError {
    PhotoError::UnsupportedFormat(format!(
        "adjustment format {} is not handled by {format_identifier}",
        layer.adjustment.format_identifier
    ))
}

/// What one stack operation did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EditStepOutcome10 {
    /// Layers currently applied (the cursor position).
    pub applied_layers: usize,
    /// Layers available to redo.
    pub redo_layers: usize,
    /// Redo layers this operation truncated (a push
    /// after undoing discards the redo branch).
    pub truncated_redo: usize,
    /// Layers this operation folded into the base to
    /// respect the undo depth.
    pub folded_into_base: usize,
    /// Current image dimensions after the operation.
    pub width: u32,
    pub height: u32,
}

impl EditStepOutcome10 {
    /// The session sits at its base image: no layer is
    /// applied.
    pub fn is_original10(&self) -> bool {
        self.applied_layers == 0
    }

    pub fn total_layers10(&self) -> usize {
        self.applied_layers + self.redo_layers
    }
}

/// The result of finishing a session: the current
/// image plus the single adjustment blob that
/// reproduces it from the base, `None` at the base
/// (an unedited asset carries no adjustment data).
#[derive(Debug, Clone)]
pub struct EditOutput10 {
    pub image: UIImage,
    pub adjustment: Option<AdjustmentData5>,
    pub is_original: bool,
    pub applied_layers: usize,
}

impl EditOutput10 {
    /// The round 1 output shape: the edited image and
    /// its adjustment description.
    pub fn to_content_editing_output10(&self, transform_count: usize) -> PHContentEditingOutput {
        PHContentEditingOutput {
            image: self.image.clone(),
            adjustment_data: format!("{transform_count} transform(s)"),
        }
    }
}

/// One open edit group: pushes accumulate into
/// `preview` and commit as one layer at `end_group10`.
#[derive(Debug, Clone)]
struct EditGroup10 {
    format_identifier: String,
    label: String,
    transforms: Vec<EditTransform>,
    preview: UIImage,
}

/// An edit session with undo/redo over one base image.
#[derive(Debug, Clone)]
pub struct UndoEditSession10 {
    base: UIImage,
    folded_count: usize,
    layers: Vec<EditLayer6>,
    cursor: usize,
    max_depth: Option<usize>,
    group: Option<EditGroup10>,
}

impl UndoEditSession10 {
    /// An unbounded session over `original`.
    pub fn new10(original: UIImage) -> Self {
        Self {
            base: original,
            folded_count: 0,
            layers: Vec::new(),
            cursor: 0,
            max_depth: None,
            group: None,
        }
    }

    /// A session whose undo stack holds at most
    /// `max_depth` layers (at least 1); older layers
    /// fold into the base.
    pub fn bounded10(original: UIImage, max_depth: usize) -> Self {
        let mut session = Self::new10(original);
        session.max_depth = Some(max_depth.max(1));
        session
    }

    pub fn with_max_depth10(mut self, max_depth: usize) -> Self {
        self.max_depth = Some(max_depth.max(1));
        self.fold_to_depth();
        self
    }

    /// Start a session on an asset's image. Assets
    /// without an image (video) cannot be edited.
    pub fn for_asset10(asset: &PHAsset) -> Result<Self, PhotoError> {
        let image = asset
            .image
            .as_ref()
            .ok_or_else(|| session_err("asset has no image to edit"))?;
        Ok(Self::new10(image.clone()))
    }

    /// Reopen an edited asset: decode the adjustment
    /// blob and rebuild it as one undoable layer over
    /// `original`. An empty payload reopens at the
    /// original with no layer.
    pub fn from_adjustment10(
        original: UIImage,
        adjustment: &AdjustmentData5,
        format_identifier: &str,
    ) -> Result<Self, PhotoError> {
        if !adjustment.can_be_handled_by(format_identifier) {
            return Err(PhotoError::UnsupportedFormat(format!(
                "adjustment format {} is not handled by {format_identifier}",
                adjustment.format_identifier
            )));
        }
        let transforms = decode_transforms6(&adjustment.data)?;
        let mut session = Self::new10(original);
        if !transforms.is_empty() {
            session.push10(format_identifier, &transforms)?;
        }
        Ok(session)
    }

    /// The base image undo stops at: the original,
    /// with any folded layers baked in.
    pub fn original10(&self) -> &UIImage {
        &self.base
    }

    fn committed_current(&self) -> &UIImage {
        if self.cursor == 0 {
            &self.base
        } else {
            &self.layers[self.cursor - 1].image
        }
    }

    /// The image the session shows now: the group
    /// preview while a group is open, else the image
    /// at the cursor.
    pub fn current10(&self) -> &UIImage {
        match &self.group {
            Some(group) => &group.preview,
            None => self.committed_current(),
        }
    }

    pub fn applied_count10(&self) -> usize {
        self.cursor
    }

    pub fn redo_count10(&self) -> usize {
        self.layers.len() - self.cursor
    }

    pub fn layer_count10(&self) -> usize {
        self.layers.len()
    }

    /// Layers folded into the base by the depth limit.
    pub fn folded_count10(&self) -> usize {
        self.folded_count
    }

    pub fn max_depth10(&self) -> Option<usize> {
        self.max_depth
    }

    /// No layer is applied and no group preview is
    /// showing: the session displays its base.
    pub fn is_original10(&self) -> bool {
        self.cursor == 0 && self.group.is_none()
    }

    pub fn is_edited10(&self) -> bool {
        !self.is_original10()
    }

    pub fn layers10(&self) -> &[EditLayer6] {
        &self.layers
    }

    pub fn applied_layers10(&self) -> &[EditLayer6] {
        &self.layers[..self.cursor]
    }

    pub fn redo_layers10(&self) -> &[EditLayer6] {
        &self.layers[self.cursor..]
    }

    pub fn group_open10(&self) -> bool {
        self.group.is_some()
    }

    pub fn group_label10(&self) -> Option<&str> {
        self.group.as_ref().map(|g| g.label.as_str())
    }

    pub fn group_transform_count10(&self) -> usize {
        self.group.as_ref().map_or(0, |g| g.transforms.len())
    }

    /// Whether `format_identifier` may undo now: an
    /// open group of its own (undo cancels the
    /// preview), or an applied layer in its format.
    pub fn can_undo10(&self, format_identifier: &str) -> bool {
        match &self.group {
            Some(group) => group.format_identifier == format_identifier,
            None => {
                self.cursor > 0
                    && self.layers[self.cursor - 1]
                        .adjustment
                        .can_be_handled_by(format_identifier)
            }
        }
    }

    /// Whether `format_identifier` may redo now. Redo
    /// is unavailable while a group is open.
    pub fn can_redo10(&self, format_identifier: &str) -> bool {
        self.group.is_none()
            && self.cursor < self.layers.len()
            && self.layers[self.cursor]
                .adjustment
                .can_be_handled_by(format_identifier)
    }

    fn outcome(&self, truncated_redo: usize, folded_into_base: usize) -> EditStepOutcome10 {
        let current = self.current10();
        EditStepOutcome10 {
            applied_layers: self.cursor,
            redo_layers: self.redo_count10(),
            truncated_redo,
            folded_into_base,
            width: current.width,
            height: current.height,
        }
    }

    /// Fold oldest applied layers into the base until
    /// the stack fits the depth limit. Only called
    /// with the cursor at the top of the stack.
    fn fold_to_depth(&mut self) -> usize {
        let Some(depth) = self.max_depth else {
            return 0;
        };
        let mut folded = 0;
        while self.layers.len() > depth && self.cursor > 0 {
            let oldest = self.layers.remove(0);
            self.base = oldest.image;
            self.cursor -= 1;
            self.folded_count += 1;
            folded += 1;
        }
        folded
    }

    /// Commit one layer from `transforms` over
    /// `image`, truncating the redo branch first.
    fn commit_layer(
        &mut self,
        format_identifier: &str,
        transforms: Vec<EditTransform>,
        image: UIImage,
    ) -> EditStepOutcome10 {
        let truncated_redo = self.redo_count10();
        self.layers.truncate(self.cursor);
        self.layers.push(EditLayer6 {
            transforms: transforms.clone(),
            image,
            adjustment: adjustment_data6(format_identifier, &transforms),
        });
        self.cursor += 1;
        let folded = self.fold_to_depth();
        self.outcome(truncated_redo, folded)
    }

    /// Push one edit step. Inside a group the step
    /// updates the preview and commits nothing yet;
    /// the group's format must match. Outside a group
    /// the step becomes a layer and truncates any redo
    /// branch. A step whose transforms fail (for
    /// example a crop outside the image) changes
    /// nothing, redo branch included.
    pub fn push10(
        &mut self,
        format_identifier: &str,
        transforms: &[EditTransform],
    ) -> Result<EditStepOutcome10, PhotoError> {
        if transforms.is_empty() {
            return Err(session_err("edit step holds no transforms"));
        }
        if let Some(group) = &mut self.group {
            if group.format_identifier != format_identifier {
                return Err(PhotoError::UnsupportedFormat(format!(
                    "adjustment format {} is not handled by {format_identifier}",
                    group.format_identifier
                )));
            }
            let preview = apply_edit(&group.preview, transforms)?;
            group.preview = preview;
            group.transforms.extend_from_slice(transforms);
            return Ok(self.outcome(0, 0));
        }
        let image = apply_edit(self.committed_current(), transforms)?;
        Ok(self.commit_layer(format_identifier, transforms.to_vec(), image))
    }

    /// Open an edit group: subsequent pushes preview
    /// together and commit as one undo step.
    pub fn begin_group10(
        &mut self,
        format_identifier: &str,
        label: &str,
    ) -> Result<(), PhotoError> {
        if self.group.is_some() {
            return Err(session_err("an edit group is already open"));
        }
        self.group = Some(EditGroup10 {
            format_identifier: format_identifier.to_string(),
            label: label.to_string(),
            transforms: Vec::new(),
            preview: self.committed_current().clone(),
        });
        Ok(())
    }

    /// Close the open group, committing its pushes as
    /// a single layer. An empty group commits nothing.
    pub fn end_group10(&mut self) -> Result<EditStepOutcome10, PhotoError> {
        let Some(group) = self.group.take() else {
            return Err(session_err("no edit group is open"));
        };
        if group.transforms.is_empty() {
            return Ok(self.outcome(0, 0));
        }
        Ok(self.commit_layer(&group.format_identifier, group.transforms, group.preview))
    }

    /// Discard the open group's preview without
    /// committing.
    pub fn cancel_group10(&mut self) -> Result<EditStepOutcome10, PhotoError> {
        if self.group.take().is_none() {
            return Err(session_err("no edit group is open"));
        }
        Ok(self.outcome(0, 0))
    }

    /// Step the cursor back one layer. With a group
    /// open, undo cancels the group preview instead.
    /// The layer survives for redo.
    pub fn undo10(
        &mut self,
        format_identifier: &str,
    ) -> Result<EditStepOutcome10, PhotoError> {
        if let Some(group) = &self.group {
            if group.format_identifier != format_identifier {
                return Err(PhotoError::UnsupportedFormat(format!(
                    "adjustment format {} is not handled by {format_identifier}",
                    group.format_identifier
                )));
            }
            self.group = None;
            return Ok(self.outcome(0, 0));
        }
        if self.cursor == 0 {
            return Err(session_err("nothing to undo"));
        }
        let layer = &self.layers[self.cursor - 1];
        if !layer.adjustment.can_be_handled_by(format_identifier) {
            return Err(foreign_err(layer, format_identifier));
        }
        self.cursor -= 1;
        Ok(self.outcome(0, 0))
    }

    /// Step the cursor forward one layer.
    pub fn redo10(
        &mut self,
        format_identifier: &str,
    ) -> Result<EditStepOutcome10, PhotoError> {
        if self.group.is_some() {
            return Err(session_err("redo is unavailable while an edit group is open"));
        }
        if self.cursor >= self.layers.len() {
            return Err(session_err("nothing to redo"));
        }
        let layer = &self.layers[self.cursor];
        if !layer.adjustment.can_be_handled_by(format_identifier) {
            return Err(foreign_err(layer, format_identifier));
        }
        self.cursor += 1;
        Ok(self.outcome(0, 0))
    }

    fn check_all_applied_handled(&self, format_identifier: &str) -> Result<(), PhotoError> {
        for layer in self.applied_layers10() {
            if !layer.adjustment.can_be_handled_by(format_identifier) {
                return Err(foreign_err(layer, format_identifier));
            }
        }
        Ok(())
    }

    /// Undo every applied layer, atomically: if any
    /// applied layer is foreign, nothing moves.
    /// Returns how many layers were undone.
    pub fn undo_all10(&mut self, format_identifier: &str) -> Result<usize, PhotoError> {
        if self.group.is_some() {
            return Err(session_err("finish the edit group before undoing all"));
        }
        self.check_all_applied_handled(format_identifier)?;
        let undone = self.cursor;
        self.cursor = 0;
        Ok(undone)
    }

    /// Revert to the base image in one step. The
    /// layers survive as a redo branch; use
    /// `discard_edits10` for the destructive revert.
    pub fn revert_to_original10(
        &mut self,
        format_identifier: &str,
    ) -> Result<EditStepOutcome10, PhotoError> {
        self.undo_all10(format_identifier)?;
        Ok(self.outcome(0, 0))
    }

    /// Redo every undone layer, atomically. Returns
    /// how many layers were redone.
    pub fn redo_all10(&mut self, format_identifier: &str) -> Result<usize, PhotoError> {
        if self.group.is_some() {
            return Err(session_err("redo is unavailable while an edit group is open"));
        }
        for layer in self.redo_layers10() {
            if !layer.adjustment.can_be_handled_by(format_identifier) {
                return Err(foreign_err(layer, format_identifier));
            }
        }
        let redone = self.redo_count10();
        self.cursor = self.layers.len();
        Ok(redone)
    }

    /// The destructive revert: throw the whole stack
    /// (and any open group) away and sit at the base.
    /// Returns how many layers were discarded. Folded
    /// layers stay baked into the base.
    pub fn discard_edits10(&mut self) -> usize {
        let discarded = self.layers.len();
        self.layers.clear();
        self.cursor = 0;
        self.group = None;
        discarded
    }

    /// Every applied layer's transforms, in order:
    /// applying them to the base reproduces the
    /// committed current image.
    pub fn flattened_transforms10(&self) -> Vec<EditTransform> {
        self.applied_layers10()
            .iter()
            .flat_map(|layer| layer.transforms.iter().copied())
            .collect()
    }

    /// The single adjustment blob for the applied
    /// stack, or `None` at the base. Refused when any
    /// applied layer is foreign: one blob carries one
    /// format identifier.
    pub fn adjustment_data10(
        &self,
        format_identifier: &str,
    ) -> Result<Option<AdjustmentData5>, PhotoError> {
        if self.cursor == 0 {
            return Ok(None);
        }
        self.check_all_applied_handled(format_identifier)?;
        Ok(Some(adjustment_data6(
            format_identifier,
            &self.flattened_transforms10(),
        )))
    }

    /// Finish the session: the current image and its
    /// adjustment blob. Refused while a group is open,
    /// since the preview has no committed layer.
    pub fn output10(&self, format_identifier: &str) -> Result<EditOutput10, PhotoError> {
        if self.group.is_some() {
            return Err(session_err("finish the edit group before producing output"));
        }
        Ok(EditOutput10 {
            image: self.committed_current().clone(),
            adjustment: self.adjustment_data10(format_identifier)?,
            is_original: self.cursor == 0,
            applied_layers: self.cursor,
        })
    }

    /// Prove the stack: reapply the flattened
    /// adjustment blob to the base through the round 6
    /// path and compare pixels with the committed
    /// current image.
    pub fn verify10(&self, format_identifier: &str) -> Result<bool, PhotoError> {
        match self.adjustment_data10(format_identifier)? {
            None => Ok(self.committed_current().pixels == self.base.pixels),
            Some(adjustment) => {
                let reapplied =
                    reapply_adjustment6(&self.base, &adjustment, format_identifier)?;
                Ok(reapplied.pixels == self.committed_current().pixels
                    && reapplied.width == self.committed_current().width
                    && reapplied.height == self.committed_current().height)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MediaSubtype, MediaType};

    const EDITOR: &str = "com.example.editor";
    const OTHER: &str = "com.other.editor";

    fn test_image() -> UIImage {
        // 4x2: distinct pixels so transforms are visible.
        let mut pixels = Vec::new();
        for i in 0..8u8 {
            pixels.extend_from_slice(&[i * 30, 255 - i * 30, i * 10, 255]);
        }
        UIImage::new(4, 2, pixels).unwrap()
    }

    fn crop2() -> EditTransform {
        EditTransform::Crop {
            x: 0,
            y: 0,
            width: 2,
            height: 2,
        }
    }

    #[test]
    fn push_undo_redo_restores_pixels() {
        let original = test_image();
        let mut session = UndoEditSession10::new10(original.clone());
        assert!(session.is_original10());
        assert!(!session.can_undo10(EDITOR));
        assert!(!session.can_redo10(EDITOR));

        let outcome = session
            .push10(EDITOR, &[EditTransform::FlipHorizontal])
            .unwrap();
        assert_eq!(outcome.applied_layers, 1);
        assert!(!outcome.is_original10());
        assert_ne!(session.current10().pixels, original.pixels);
        assert!(session.can_undo10(EDITOR));
        assert!(!session.can_redo10(EDITOR));

        let flipped = session.current10().clone();
        session
            .push10(EDITOR, &[EditTransform::Rotate { quarter_turns: 1 }])
            .unwrap();
        assert_eq!((session.current10().width, session.current10().height), (2, 4));

        let outcome = session.undo10(EDITOR).unwrap();
        assert_eq!(outcome.applied_layers, 1);
        assert_eq!(outcome.redo_layers, 1);
        assert_eq!(session.current10().pixels, flipped.pixels);
        assert!(session.can_redo10(EDITOR));

        session.undo10(EDITOR).unwrap();
        assert_eq!(session.current10().pixels, original.pixels);
        assert!(session.is_original10());
        assert!(session.undo10(EDITOR).is_err());

        session.redo10(EDITOR).unwrap();
        session.redo10(EDITOR).unwrap();
        assert_eq!((session.current10().width, session.current10().height), (2, 4));
        assert!(session.redo10(EDITOR).is_err());
        assert!(session.verify10(EDITOR).unwrap());
    }

    #[test]
    fn push_after_undo_truncates_redo_branch() {
        let mut session = UndoEditSession10::new10(test_image());
        session.push10(EDITOR, &[EditTransform::FlipHorizontal]).unwrap();
        session.push10(EDITOR, &[EditTransform::FlipVertical]).unwrap();
        session.undo10(EDITOR).unwrap();
        assert_eq!(session.redo_count10(), 1);

        let outcome = session.push10(EDITOR, &[crop2()]).unwrap();
        assert_eq!(outcome.truncated_redo, 1);
        assert_eq!(outcome.applied_layers, 2);
        assert_eq!(outcome.redo_layers, 0);
        assert!(!session.can_redo10(EDITOR));
        assert!(session.redo10(EDITOR).is_err());
        // The current image is flip-then-crop, with no
        // trace of the truncated flip-vertical layer.
        let expected = apply_edit(
            &test_image(),
            &[EditTransform::FlipHorizontal, crop2()],
        )
        .unwrap();
        assert_eq!(session.current10().pixels, expected.pixels);
    }

    #[test]
    fn failed_push_leaves_stack_and_redo_branch_untouched() {
        let mut session = UndoEditSession10::new10(test_image());
        session.push10(EDITOR, &[EditTransform::FlipHorizontal]).unwrap();
        session.push10(EDITOR, &[EditTransform::FlipVertical]).unwrap();
        session.undo10(EDITOR).unwrap();
        let bad_crop = EditTransform::Crop {
            x: 3,
            y: 0,
            width: 2,
            height: 2,
        };
        assert!(session.push10(EDITOR, &[bad_crop]).is_err());
        assert_eq!(session.applied_count10(), 1);
        assert_eq!(session.redo_count10(), 1);
        // The redo branch survived the failed push.
        session.redo10(EDITOR).unwrap();
        assert_eq!(session.applied_count10(), 2);
        assert!(session.push10(EDITOR, &[]).is_err());
        assert_eq!(session.layer_count10(), 2);
    }

    #[test]
    fn revert_to_original_is_undoable_discard_is_not() {
        let original = test_image();
        let mut session = UndoEditSession10::new10(original.clone());
        session.push10(EDITOR, &[EditTransform::FlipHorizontal]).unwrap();
        session.push10(EDITOR, &[crop2()]).unwrap();
        session
            .push10(EDITOR, &[EditTransform::Rotate { quarter_turns: 1 }])
            .unwrap();
        let edited = session.current10().clone();

        let outcome = session.revert_to_original10(EDITOR).unwrap();
        assert!(outcome.is_original10());
        assert_eq!(outcome.redo_layers, 3);
        assert_eq!(session.current10().pixels, original.pixels);

        assert_eq!(session.redo_all10(EDITOR).unwrap(), 3);
        assert_eq!(session.current10().pixels, edited.pixels);

        session.revert_to_original10(EDITOR).unwrap();
        assert_eq!(session.discard_edits10(), 3);
        assert_eq!(session.layer_count10(), 0);
        assert!(!session.can_undo10(EDITOR));
        assert!(!session.can_redo10(EDITOR));
        assert_eq!(session.current10().pixels, original.pixels);
        assert_eq!(session.undo_all10(EDITOR).unwrap(), 0);
    }

    #[test]
    fn foreign_editor_cannot_move_the_cursor() {
        let mut session = UndoEditSession10::new10(test_image());
        session.push10(EDITOR, &[EditTransform::FlipHorizontal]).unwrap();
        assert!(!session.can_undo10(OTHER));
        assert!(matches!(
            session.undo10(OTHER),
            Err(PhotoError::UnsupportedFormat(_))
        ));
        assert_eq!(session.applied_count10(), 1);

        // A foreign layer on top blocks undo-all
        // atomically: the cursor does not move at all.
        session.push10(OTHER, &[EditTransform::FlipVertical]).unwrap();
        assert!(session.undo_all10(EDITOR).is_err());
        assert_eq!(session.applied_count10(), 2);
        assert!(session.revert_to_original10(EDITOR).is_err());
        assert_eq!(session.applied_count10(), 2);
        // Each editor peels its own layer.
        session.undo10(OTHER).unwrap();
        assert_eq!(session.undo_all10(EDITOR).unwrap(), 1);
        assert!(session.is_original10());
        // Redo is gated the same way.
        assert!(session.redo_all10(EDITOR).is_err());
        session.redo10(EDITOR).unwrap();
        assert_eq!(session.applied_count10(), 1);
    }

    #[test]
    fn bounded_depth_folds_oldest_layer_into_base() {
        let original = test_image();
        let mut session = UndoEditSession10::bounded10(original.clone(), 2);
        session.push10(EDITOR, &[EditTransform::FlipHorizontal]).unwrap();
        let after_first = session.current10().clone();
        session.push10(EDITOR, &[EditTransform::FlipVertical]).unwrap();
        let outcome = session
            .push10(EDITOR, &[EditTransform::Rotate { quarter_turns: 2 }])
            .unwrap();
        assert_eq!(outcome.folded_into_base, 1);
        assert_eq!(session.folded_count10(), 1);
        assert_eq!(session.layer_count10(), 2);
        // The base is now the first layer's output.
        assert_eq!(session.original10().pixels, after_first.pixels);
        assert_ne!(session.original10().pixels, original.pixels);
        // Undo stops at the folded base.
        session.undo10(EDITOR).unwrap();
        session.undo10(EDITOR).unwrap();
        assert_eq!(session.current10().pixels, after_first.pixels);
        assert!(!session.can_undo10(EDITOR));
        assert!(session.undo10(EDITOR).is_err());
        // The remaining stack still verifies against
        // the folded base.
        session.redo_all10(EDITOR).unwrap();
        assert!(session.verify10(EDITOR).unwrap());
    }

    #[test]
    fn group_commits_as_one_undo_step() {
        let original = test_image();
        let mut session = UndoEditSession10::new10(original.clone());
        session.begin_group10(EDITOR, "filter").unwrap();
        assert!(session.begin_group10(EDITOR, "again").is_err());
        session.push10(EDITOR, &[EditTransform::FlipHorizontal]).unwrap();
        session
            .push10(EDITOR, &[EditTransform::Rotate { quarter_turns: 1 }])
            .unwrap();
        // Preview shows both steps; nothing committed.
        assert_eq!(session.applied_count10(), 0);
        assert_eq!(session.group_transform_count10(), 2);
        assert_eq!(session.group_label10(), Some("filter"));
        assert_eq!((session.current10().width, session.current10().height), (2, 4));
        assert!(session.output10(EDITOR).is_err());
        assert!(session.redo10(EDITOR).is_err());

        let outcome = session.end_group10().unwrap();
        assert_eq!(outcome.applied_layers, 1);
        assert_eq!(session.layer_count10(), 1);
        assert_eq!(session.layers10()[0].transforms.len(), 2);
        // One undo removes the whole group.
        session.undo10(EDITOR).unwrap();
        assert_eq!(session.current10().pixels, original.pixels);
        assert!(session.end_group10().is_err());
    }

    #[test]
    fn undo_during_group_cancels_the_preview() {
        let original = test_image();
        let mut session = UndoEditSession10::new10(original.clone());
        session.push10(EDITOR, &[EditTransform::FlipHorizontal]).unwrap();
        let committed = session.current10().clone();
        session.begin_group10(EDITOR, "drag").unwrap();
        session.push10(EDITOR, &[crop2()]).unwrap();
        assert_ne!(session.current10().pixels, committed.pixels);
        assert!(session.can_undo10(EDITOR));
        assert!(!session.can_undo10(OTHER));

        session.undo10(EDITOR).unwrap();
        assert!(!session.group_open10());
        assert_eq!(session.current10().pixels, committed.pixels);
        assert_eq!(session.layer_count10(), 1);
        assert!(!session.can_redo10(EDITOR));

        // cancel_group10 discards the same way, and an
        // empty group commits no layer.
        session.begin_group10(EDITOR, "empty").unwrap();
        let outcome = session.end_group10().unwrap();
        assert_eq!(outcome.applied_layers, 1);
        assert_eq!(session.layer_count10(), 1);
        session.begin_group10(EDITOR, "drag2").unwrap();
        session.push10(EDITOR, &[EditTransform::FlipVertical]).unwrap();
        session.cancel_group10().unwrap();
        assert_eq!(session.current10().pixels, committed.pixels);
        assert!(session.cancel_group10().is_err());
    }

    #[test]
    fn output_adjustment_reopens_the_same_edit() {
        let original = test_image();
        let mut session = UndoEditSession10::new10(original.clone());
        // At the base there is no adjustment data.
        let output = session.output10(EDITOR).unwrap();
        assert!(output.is_original);
        assert!(output.adjustment.is_none());

        session.push10(EDITOR, &[EditTransform::FlipHorizontal]).unwrap();
        session.push10(EDITOR, &[crop2()]).unwrap();
        let output = session.output10(EDITOR).unwrap();
        assert!(!output.is_original);
        assert_eq!(output.applied_layers, 2);
        let adjustment = output.adjustment.clone().unwrap();
        // The blob reapplies to the original exactly.
        let reapplied = reapply_adjustment6(&original, &adjustment, EDITOR).unwrap();
        assert_eq!(reapplied.pixels, session.current10().pixels);
        // A foreign editor gets no blob and no output.
        assert!(session.adjustment_data10(OTHER).is_err());
        assert!(session.output10(OTHER).is_err());
        // Reopening rebuilds one undoable layer.
        let mut reopened =
            UndoEditSession10::from_adjustment10(original.clone(), &adjustment, EDITOR).unwrap();
        assert_eq!(reopened.current10().pixels, session.current10().pixels);
        assert_eq!(reopened.layer_count10(), 1);
        reopened.undo10(EDITOR).unwrap();
        assert_eq!(reopened.current10().pixels, original.pixels);
        assert!(
            UndoEditSession10::from_adjustment10(original, &adjustment, OTHER).is_err()
        );
        // The round 1 output shape carries the image.
        let legacy = output.to_content_editing_output10(session.flattened_transforms10().len());
        assert_eq!(legacy.adjustment_data, "2 transform(s)");
        assert_eq!(legacy.image.pixels, session.current10().pixels);
    }

    #[test]
    fn session_starts_from_an_asset() {
        let asset = PHAsset {
            id: 7,
            media_type: MediaType::Image,
            media_subtype: MediaSubtype::None,
            width: 4,
            height: 2,
            creation_date: 0.0,
            image: Some(test_image()),
            is_favorite: false,
            is_hidden: false,
        };
        let mut session = UndoEditSession10::for_asset10(&asset).unwrap();
        session.push10(EDITOR, &[crop2()]).unwrap();
        assert_eq!((session.current10().width, session.current10().height), (2, 2));
        // A video asset has no image to edit.
        let video = PHAsset {
            image: None,
            media_type: MediaType::Video,
            ..asset
        };
        assert!(UndoEditSession10::for_asset10(&video).is_err());
    }

    #[test]
    fn depth_limit_applies_when_set_late() {
        let mut session = UndoEditSession10::new10(test_image());
        session.push10(EDITOR, &[EditTransform::FlipHorizontal]).unwrap();
        session.push10(EDITOR, &[EditTransform::FlipVertical]).unwrap();
        session.push10(EDITOR, &[EditTransform::Rotate { quarter_turns: 2 }]).unwrap();
        let edited = session.current10().clone();
        session = session.with_max_depth10(1);
        assert_eq!(session.folded_count10(), 2);
        assert_eq!(session.layer_count10(), 1);
        assert_eq!(session.current10().pixels, edited.pixels);
        session.undo10(EDITOR).unwrap();
        assert!(!session.can_undo10(EDITOR));
        assert_eq!(session.max_depth10(), Some(1));
    }
}
