//! Photos round 14: content editing with adjustment
//! data.
//!
//! When an app edits a photo, the library keeps the
//! original and records `PHAdjustmentData`: the editing
//! app's format identifier, a format version, and opaque
//! bytes describing the edit. The same app can later
//! re-edit from the original plus its adjustment data,
//! and the user can revert to the original at any time.
//! An app handles adjustment data only when the format
//! identifier matches its own and the format version is
//! one it understands: same major version, minor version
//! no newer than its own.
//!
//! `AdjustmentData14` encodes and decodes the record
//! (magic, format identifier, version, payload) with
//! strict bounds. `EditingSession14` runs one edit:
//! begin from an asset's original and prior adjustment
//! data, finish with rendered output plus new adjustment
//! data, or cancel leaving the asset untouched. Finishing
//! requires rendered output; output whose aspect ratio
//! differs from the input's is refused, because the
//! library would crop the edit silently. Reverting is
//! only possible when adjustment data exists.
//! `apply_adjustment_batch14` applies one app's edit
//! across assets, skipping assets whose adjustment data
//! the app cannot handle and reporting each outcome.

/// Magic bytes at the start of an encoded adjustment
/// record.
pub const ADJUSTMENT_MAGIC14: &[u8; 4] = b"ADJ1";

/// Format version of adjustment data.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct FormatVersion14 {
    pub major: u16,
    pub minor: u16,
}

/// Adjustment data recorded with an edited asset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdjustmentData14 {
    pub format_id: String,
    pub version: FormatVersion14,
    pub payload: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdjustmentError14 {
    /// The record does not start with the magic bytes.
    BadMagic,
    /// The record ends inside a field.
    Truncated { field: &'static str },
    /// The format identifier is not valid UTF-8.
    BadFormatId,
    /// An empty format identifier.
    EmptyFormatId,
}

impl AdjustmentData14 {
    /// Encode: magic, u16 identifier length, identifier,
    /// u16 major, u16 minor, u32 payload length, payload.
    pub fn encode14(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(ADJUSTMENT_MAGIC14);
        out.extend_from_slice(&(self.format_id.len() as u16).to_le_bytes());
        out.extend_from_slice(self.format_id.as_bytes());
        out.extend_from_slice(&self.version.major.to_le_bytes());
        out.extend_from_slice(&self.version.minor.to_le_bytes());
        out.extend_from_slice(&(self.payload.len() as u32).to_le_bytes());
        out.extend_from_slice(&self.payload);
        out
    }

    /// Decode a record strictly; trailing bytes refuse.
    pub fn decode14(bytes: &[u8]) -> Result<Self, AdjustmentError14> {
        if bytes.len() < 4 || &bytes[..4] != ADJUSTMENT_MAGIC14 {
            return Err(AdjustmentError14::BadMagic);
        }
        fn take<'a>(
            bytes: &'a [u8],
            at: &mut usize,
            n: usize,
            field: &'static str,
        ) -> Result<&'a [u8], AdjustmentError14> {
            if bytes.len() - *at < n {
                return Err(AdjustmentError14::Truncated { field });
            }
            let slice = &bytes[*at..*at + n];
            *at += n;
            Ok(slice)
        }
        let mut at = 4usize;
        let id_len = u16::from_le_bytes(take(bytes, &mut at, 2, "id length")?.try_into().unwrap());
        let id_bytes = take(bytes, &mut at, id_len as usize, "format id")?;
        let format_id =
            String::from_utf8(id_bytes.to_vec()).map_err(|_| AdjustmentError14::BadFormatId)?;
        if format_id.is_empty() {
            return Err(AdjustmentError14::EmptyFormatId);
        }
        let major = u16::from_le_bytes(take(bytes, &mut at, 2, "major")?.try_into().unwrap());
        let minor = u16::from_le_bytes(take(bytes, &mut at, 2, "minor")?.try_into().unwrap());
        let payload_len =
            u32::from_le_bytes(take(bytes, &mut at, 4, "payload length")?.try_into().unwrap());
        let payload = take(bytes, &mut at, payload_len as usize, "payload")?.to_vec();
        if at != bytes.len() {
            return Err(AdjustmentError14::Truncated { field: "trailing" });
        }
        Ok(AdjustmentData14 {
            format_id,
            version: FormatVersion14 { major, minor },
            payload,
        })
    }

    /// Whether an editor with this format id and version
    /// can handle the data: same identifier, same major,
    /// minor no newer than the editor's.
    pub fn can_handle14(&self, format_id: &str, editor_version: FormatVersion14) -> bool {
        self.format_id == format_id
            && self.version.major == editor_version.major
            && self.version.minor <= editor_version.minor
    }
}

/// An asset's edit state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditableAsset14 {
    pub id: u64,
    /// Original pixel size (width, height).
    pub original_pixels: (u32, u32),
    pub adjustment: Option<AdjustmentData14>,
    /// Rendered output size after the last edit.
    pub rendered_pixels: Option<(u32, u32)>,
}

impl EditableAsset14 {
    pub fn new14(id: u64, original_pixels: (u32, u32)) -> Self {
        EditableAsset14 {
            id,
            original_pixels,
            adjustment: None,
            rendered_pixels: None,
        }
    }

    /// The size the library displays: rendered output
    /// when edited, the original otherwise.
    pub fn display_pixels14(&self) -> (u32, u32) {
        self.rendered_pixels.unwrap_or(self.original_pixels)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditError14 {
    /// The session already finished or cancelled.
    SessionClosed,
    /// Finish was called without rendered output.
    MissingRenderedOutput,
    /// Rendered output changes the aspect ratio.
    AspectChanged { input: (u32, u32), output: (u32, u32) },
    /// Revert was requested on an unedited asset.
    NothingToRevert,
    /// The prior adjustment data belongs to another editor.
    UnhandledAdjustment { format_id: String },
}

fn same_aspect14(a: (u32, u32), b: (u32, u32)) -> bool {
    // Cross-multiply in u64 to avoid float rounding.
    a.0 as u64 * b.1 as u64 == b.0 as u64 * a.1 as u64
}

/// One content-editing session over an asset.
#[derive(Debug)]
pub struct EditingSession14<'a> {
    asset: &'a mut EditableAsset14,
    editor_id: String,
    editor_version: FormatVersion14,
    closed: bool,
}

impl<'a> EditingSession14<'a> {
    /// Begin editing. When the asset carries adjustment
    /// data this editor cannot handle, the session refuses
    /// (the app must edit from the rendered output instead,
    /// which the library does not offer).
    pub fn begin14(
        asset: &'a mut EditableAsset14,
        editor_id: &str,
        editor_version: FormatVersion14,
    ) -> Result<Self, EditError14> {
        if let Some(adj) = &asset.adjustment {
            if !adj.can_handle14(editor_id, editor_version) {
                return Err(EditError14::UnhandledAdjustment {
                    format_id: adj.format_id.clone(),
                });
            }
        }
        Ok(EditingSession14 {
            asset,
            editor_id: editor_id.to_string(),
            editor_version,
            closed: false,
        })
    }

    /// The prior adjustment payload to re-apply, when the
    /// asset was edited before by this editor.
    pub fn prior_payload14(&self) -> Option<&[u8]> {
        self.asset.adjustment.as_ref().map(|a| a.payload.as_slice())
    }

    /// Finish with rendered output and the new adjustment
    /// payload. The output must keep the original aspect
    /// ratio.
    pub fn finish14(
        &mut self,
        rendered_pixels: (u32, u32),
        payload: Vec<u8>,
    ) -> Result<(), EditError14> {
        if self.closed {
            return Err(EditError14::SessionClosed);
        }
        if rendered_pixels.0 == 0 || rendered_pixels.1 == 0 {
            return Err(EditError14::MissingRenderedOutput);
        }
        if !same_aspect14(self.asset.original_pixels, rendered_pixels) {
            return Err(EditError14::AspectChanged {
                input: self.asset.original_pixels,
                output: rendered_pixels,
            });
        }
        self.asset.adjustment = Some(AdjustmentData14 {
            format_id: self.editor_id.clone(),
            version: self.editor_version,
            payload,
        });
        self.asset.rendered_pixels = Some(rendered_pixels);
        self.closed = true;
        Ok(())
    }

    /// Cancel: the asset keeps its prior state.
    pub fn cancel14(&mut self) {
        self.closed = true;
    }
}

/// Revert an asset to its original: clears adjustment
/// data and rendered output.
pub fn revert_asset14(asset: &mut EditableAsset14) -> Result<(), EditError14> {
    if asset.adjustment.is_none() {
        return Err(EditError14::NothingToRevert);
    }
    asset.adjustment = None;
    asset.rendered_pixels = None;
    Ok(())
}

/// Outcome of one asset in a batch edit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BatchOutcome14 {
    Edited,
    SkippedUnhandled { format_id: String },
}

/// Apply one editor's adjustment across assets. Assets
/// whose adjustment data the editor cannot handle are
/// skipped; the rest receive the payload at their
/// original size.
pub fn apply_adjustment_batch14(
    assets: &mut [EditableAsset14],
    editor_id: &str,
    editor_version: FormatVersion14,
    payload: &[u8],
) -> Vec<BatchOutcome14> {
    assets
        .iter_mut()
        .map(|asset| {
            if let Some(adj) = &asset.adjustment {
                if !adj.can_handle14(editor_id, editor_version) {
                    return BatchOutcome14::SkippedUnhandled {
                        format_id: adj.format_id.clone(),
                    };
                }
            }
            asset.adjustment = Some(AdjustmentData14 {
                format_id: editor_id.to_string(),
                version: editor_version,
                payload: payload.to_vec(),
            });
            asset.rendered_pixels = Some(asset.original_pixels);
            BatchOutcome14::Edited
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v14(major: u16, minor: u16) -> FormatVersion14 {
        FormatVersion14 { major, minor }
    }

    fn adjustment14() -> AdjustmentData14 {
        AdjustmentData14 {
            format_id: "com.example.filters".into(),
            version: v14(2, 1),
            payload: vec![1, 2, 3, 4],
        }
    }

    #[test]
    fn adjustment_record_round_trips() {
        let adj = adjustment14();
        let decoded = AdjustmentData14::decode14(&adj.encode14()).unwrap();
        assert_eq!(decoded, adj);
    }

    #[test]
    fn decode_refuses_bad_magic_and_truncation() {
        assert_eq!(
            AdjustmentData14::decode14(b"XXXX...."),
            Err(AdjustmentError14::BadMagic)
        );
        let encoded = adjustment14().encode14();
        assert!(matches!(
            AdjustmentData14::decode14(&encoded[..encoded.len() - 2]),
            Err(AdjustmentError14::Truncated { .. })
        ));
    }

    #[test]
    fn decode_refuses_trailing_bytes() {
        let mut encoded = adjustment14().encode14();
        encoded.push(9);
        assert!(matches!(
            AdjustmentData14::decode14(&encoded),
            Err(AdjustmentError14::Truncated { .. })
        ));
    }

    #[test]
    fn can_handle_checks_id_and_version() {
        let adj = adjustment14();
        assert!(adj.can_handle14("com.example.filters", v14(2, 1)));
        assert!(adj.can_handle14("com.example.filters", v14(2, 3)));
        assert!(!adj.can_handle14("com.example.filters", v14(2, 0)));
        assert!(!adj.can_handle14("com.example.filters", v14(3, 0)));
        assert!(!adj.can_handle14("com.other", v14(2, 1)));
    }

    #[test]
    fn session_finish_records_adjustment() {
        let mut asset = EditableAsset14::new14(1, (4000, 3000));
        let mut session =
            EditingSession14::begin14(&mut asset, "com.example.filters", v14(2, 1)).unwrap();
        assert_eq!(session.prior_payload14(), None);
        session.finish14((2000, 1500), vec![9]).unwrap();
        assert_eq!(asset.display_pixels14(), (2000, 1500));
        assert_eq!(asset.adjustment.as_ref().unwrap().payload, vec![9]);
    }

    #[test]
    fn session_finish_refuses_aspect_change() {
        let mut asset = EditableAsset14::new14(1, (4000, 3000));
        let mut session =
            EditingSession14::begin14(&mut asset, "com.example.filters", v14(2, 1)).unwrap();
        assert_eq!(
            session.finish14((2000, 2000), vec![9]),
            Err(EditError14::AspectChanged {
                input: (4000, 3000),
                output: (2000, 2000)
            })
        );
        assert!(asset.adjustment.is_none());
    }

    #[test]
    fn session_finish_requires_output_and_open_session() {
        let mut asset = EditableAsset14::new14(1, (100, 100));
        let mut session =
            EditingSession14::begin14(&mut asset, "com.example.filters", v14(2, 1)).unwrap();
        assert_eq!(
            session.finish14((0, 0), vec![]),
            Err(EditError14::MissingRenderedOutput)
        );
        session.cancel14();
        assert_eq!(
            session.finish14((100, 100), vec![]),
            Err(EditError14::SessionClosed)
        );
        assert!(asset.adjustment.is_none());
    }

    #[test]
    fn re_edit_sees_prior_payload() {
        let mut asset = EditableAsset14::new14(1, (100, 100));
        asset.adjustment = Some(adjustment14());
        asset.rendered_pixels = Some((100, 100));
        let session =
            EditingSession14::begin14(&mut asset, "com.example.filters", v14(2, 2)).unwrap();
        assert_eq!(session.prior_payload14(), Some(&[1, 2, 3, 4][..]));
    }

    #[test]
    fn foreign_adjustment_blocks_session() {
        let mut asset = EditableAsset14::new14(1, (100, 100));
        asset.adjustment = Some(adjustment14());
        assert_eq!(
            EditingSession14::begin14(&mut asset, "com.other", v14(1, 0)).unwrap_err(),
            EditError14::UnhandledAdjustment {
                format_id: "com.example.filters".into()
            }
        );
    }

    #[test]
    fn revert_clears_edit_state() {
        let mut asset = EditableAsset14::new14(1, (100, 100));
        assert_eq!(revert_asset14(&mut asset), Err(EditError14::NothingToRevert));
        asset.adjustment = Some(adjustment14());
        asset.rendered_pixels = Some((50, 50));
        revert_asset14(&mut asset).unwrap();
        assert!(asset.adjustment.is_none());
        assert_eq!(asset.display_pixels14(), (100, 100));
    }

    #[test]
    fn batch_skips_unhandled_assets() {
        let mut assets = vec![
            EditableAsset14::new14(1, (100, 100)),
            EditableAsset14::new14(2, (100, 100)),
            EditableAsset14::new14(3, (100, 100)),
        ];
        assets[1].adjustment = Some(AdjustmentData14 {
            format_id: "com.other".into(),
            version: v14(1, 0),
            payload: vec![],
        });
        let outcomes =
            apply_adjustment_batch14(&mut assets, "com.example.filters", v14(2, 1), &[7]);
        assert_eq!(outcomes[0], BatchOutcome14::Edited);
        assert_eq!(
            outcomes[1],
            BatchOutcome14::SkippedUnhandled {
                format_id: "com.other".into()
            }
        );
        assert_eq!(outcomes[2], BatchOutcome14::Edited);
        assert_eq!(assets[0].adjustment.as_ref().unwrap().payload, vec![7]);
        assert_eq!(assets[1].adjustment.as_ref().unwrap().format_id, "com.other");
    }
}
