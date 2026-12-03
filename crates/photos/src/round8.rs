//! Photos round 8: asset-resource version selection and
//! request lifecycle.
//!
//! Round 5 names an asset's resources and picks one by
//! purpose. Real libraries hold several *versions* of the
//! same resource: an edited render and the original, a
//! full-size file that only exists in iCloud and a smaller
//! local copy, an adjustment base paired with adjustment
//! data only one editor can resume. This round models the
//! choice apps actually face.
//!
//! `select_resource_version8` ranks versions by purpose,
//! then applies the request's constraints: versions that
//! need the network are skipped when the request forbids
//! it (falling back to a local, possibly degraded,
//! version), versions over `max_bytes` are filtered out
//! (falling back to the smallest version that still
//! satisfies the purpose within the best available tier),
//! and an edit request only pairs the adjustment base
//! with adjustment data whose format identifier matches
//! the editor asking. The result carries the fallback
//! chain that was considered and a reason, so a caller
//! can tell a degraded pick from an ideal one. When no
//! version satisfies the request the refusal is typed
//! and lists why each candidate was rejected.
//!
//! `ResourceDelivery8` is the request lifecycle over
//! caller ticks: start, monotonic progress fractions,
//! and a final delivery of the chosen version's byte
//! count, or a cancellation that stops progress with no
//! delivery. A display request for a network version
//! delivers a degraded local preview first and the final
//! version when progress completes, the two-phase
//! callback shape `PHImageManager` uses. Revoking
//! network access mid-flight stalls progress instead of
//! advancing it.

use crate::round5::{resources_for_asset5, AssetResource5, ResourceType5};
use crate::PHAsset;

/// One concrete version of an asset resource: the same
/// resource kind can appear several times with different
/// sizes, edit states, and availability.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceVersion8 {
    pub resource_type: ResourceType5,
    /// Uniform type identifier, e.g. `public.jpeg`.
    pub uti: String,
    pub byte_size: usize,
    pub pixel_width: u32,
    pub pixel_height: u32,
    /// False when the version must be downloaded first.
    pub locally_available: bool,
    /// True when this version carries the user's edits
    /// (a rendered output), false for an original.
    pub edited: bool,
    /// Editor format identifier; set on adjustment data,
    /// naming the editor that wrote it.
    pub format_id: Option<String>,
}

impl ResourceVersion8 {
    pub fn new8(
        resource_type: ResourceType5,
        uti: &str,
        byte_size: usize,
        pixel_width: u32,
        pixel_height: u32,
        locally_available: bool,
        edited: bool,
        format_id: Option<String>,
    ) -> Self {
        Self {
            resource_type,
            uti: uti.to_string(),
            byte_size,
            pixel_width,
            pixel_height,
            locally_available,
            edited,
            format_id,
        }
    }

    /// The version must be fetched over the network.
    pub fn requires_network8(&self) -> bool {
        !self.locally_available
    }

    pub fn is_adjustment_data8(&self) -> bool {
        self.resource_type == ResourceType5::AdjustmentData
    }

    /// Adjustment bases hold the unedited original an
    /// editor resumes from.
    pub fn is_adjustment_base8(&self) -> bool {
        matches!(
            self.resource_type,
            ResourceType5::AdjustmentBasePhoto
                | ResourceType5::AdjustmentBaseVideo
                | ResourceType5::AdjustmentBasePairedVideo
        )
    }

    /// Renderable versions carry pixels; adjustment data
    /// alone cannot be displayed or exported.
    pub fn is_renderable8(&self) -> bool {
        !self.is_adjustment_data8()
    }
}

/// Versions derived from round 5 resources: rendered
/// resources carry the asset's edit state, bases and
/// adjustment data are originals, adjustment data names
/// its editor, and full-size versions are local only
/// when `fullsize_local` says the download already
/// happened.
pub fn versions_from_resources8(
    resources: &[AssetResource5],
    edited: bool,
    format_id: Option<&str>,
    fullsize_local: bool,
) -> Vec<ResourceVersion8> {
    resources
        .iter()
        .map(|r| {
            let is_base = matches!(
                r.resource_type,
                ResourceType5::AdjustmentBasePhoto
                    | ResourceType5::AdjustmentBaseVideo
                    | ResourceType5::AdjustmentBasePairedVideo
            );
            let is_data = r.resource_type == ResourceType5::AdjustmentData;
            ResourceVersion8 {
                resource_type: r.resource_type,
                uti: r.uti.clone(),
                byte_size: r.byte_size,
                pixel_width: r.pixel_width,
                pixel_height: r.pixel_height,
                locally_available: if r.resource_type.is_full_size() {
                    fullsize_local
                } else {
                    true
                },
                edited: edited && !is_base && !is_data,
                format_id: if is_data {
                    format_id.map(|f| f.to_string())
                } else {
                    None
                },
            }
        })
        .collect()
}

/// The versions an asset carries, built from its round 5
/// resource set.
pub fn versions_for_asset8(
    asset: &PHAsset,
    edited: bool,
    format_id: Option<&str>,
    fullsize_local: bool,
) -> Vec<ResourceVersion8> {
    versions_from_resources8(
        &resources_for_asset5(asset, edited),
        edited,
        format_id,
        fullsize_local,
    )
}

/// What a version request wants the bytes for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose8 {
    /// Show it: the rendered photo/video.
    Display,
    /// Resume or start an edit: the adjustment base
    /// when its adjustment data is resumable, else the
    /// full-size original.
    Edit,
    /// Write it out: the full-size version.
    Export,
    /// Preserve it: the full-size original.
    Backup,
}

/// One version-selection request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceRequest8 {
    pub purpose: Purpose8,
    pub allow_network: bool,
    pub max_bytes: Option<usize>,
    /// The requesting editor's format identifier; only
    /// adjustment data written in this format can be
    /// resumed.
    pub editor_format_id: Option<String>,
    /// Prefer the edited render over the original.
    pub prefer_edited: bool,
}

impl ResourceRequest8 {
    pub fn display8() -> Self {
        Self {
            purpose: Purpose8::Display,
            allow_network: true,
            max_bytes: None,
            editor_format_id: None,
            prefer_edited: true,
        }
    }

    pub fn edit8(editor_format_id: Option<&str>) -> Self {
        Self {
            purpose: Purpose8::Edit,
            allow_network: true,
            max_bytes: None,
            editor_format_id: editor_format_id.map(|f| f.to_string()),
            prefer_edited: false,
        }
    }

    pub fn export8() -> Self {
        Self {
            purpose: Purpose8::Export,
            allow_network: true,
            max_bytes: None,
            editor_format_id: None,
            prefer_edited: true,
        }
    }

    pub fn backup8() -> Self {
        Self {
            purpose: Purpose8::Backup,
            allow_network: true,
            max_bytes: None,
            editor_format_id: None,
            prefer_edited: false,
        }
    }

    pub fn without_network8(mut self) -> Self {
        self.allow_network = false;
        self
    }

    pub fn with_max_bytes8(mut self, max_bytes: usize) -> Self {
        self.max_bytes = Some(max_bytes);
        self
    }

    pub fn with_prefer_edited8(mut self, prefer_edited: bool) -> Self {
        self.prefer_edited = prefer_edited;
        self
    }
}

impl Default for ResourceRequest8 {
    fn default() -> Self {
        Self::display8()
    }
}

/// A successful selection: the chosen version, the
/// fallback chain considered (eligible versions in
/// preference order, chosen first), the versions
/// rejected with their reasons, and why this pick won.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selection8 {
    pub chosen: ResourceVersion8,
    pub fallback_chain: Vec<ResourceVersion8>,
    pub rejected: Vec<(ResourceVersion8, String)>,
    pub reason: String,
    /// True when constraints forced a lower preference
    /// tier than the ideal pick.
    pub degraded: bool,
    /// For an edit request whose editor can resume the
    /// asset's adjustment data: that data version, to be
    /// delivered alongside the chosen base.
    pub adjustment_data: Option<ResourceVersion8>,
}

/// Why a selection refused every version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelectionError8 {
    /// The version list was empty.
    NoVersions,
    /// Versions exist but none satisfies the request;
    /// one reason per rejected candidate.
    NoVersionSatisfies { reasons: Vec<String> },
}

impl std::fmt::Display for SelectionError8 {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoVersions => write!(f, "asset has no resource versions"),
            Self::NoVersionSatisfies { reasons } => {
                write!(f, "no resource version satisfies the request: {}", reasons.join("; "))
            }
        }
    }
}

impl std::error::Error for SelectionError8 {}

/// Preference tier for a version under a purpose; lower
/// is better, `None` means the version cannot serve the
/// purpose at all.
fn rank8(version: &ResourceVersion8, request: &ResourceRequest8, adj_match: bool) -> Option<u32> {
    use ResourceType5 as T;
    let edited_match = version.edited == request.prefer_edited;
    let tier = |matched: u32| if edited_match { matched } else { matched + 1 };
    let rank = match request.purpose {
        Purpose8::Display => match version.resource_type {
            T::Photo | T::Video | T::Audio => tier(0),
            T::FullSizePhoto | T::FullSizeVideo => tier(2),
            T::AlternatePhoto => 4,
            T::PairedVideo | T::FullSizePairedVideo => 5,
            T::AdjustmentBasePhoto | T::AdjustmentBaseVideo | T::AdjustmentBasePairedVideo => 6,
            T::AdjustmentData => return None,
        },
        Purpose8::Edit => match version.resource_type {
            T::AdjustmentBasePhoto | T::AdjustmentBaseVideo | T::AdjustmentBasePairedVideo => {
                if adj_match {
                    0
                } else {
                    1
                }
            }
            T::FullSizePhoto | T::FullSizeVideo => {
                if version.edited {
                    3
                } else if adj_match {
                    1
                } else {
                    0
                }
            }
            T::Photo | T::Video => {
                if version.edited {
                    5
                } else {
                    4
                }
            }
            T::AlternatePhoto => 6,
            T::PairedVideo | T::FullSizePairedVideo => 7,
            T::Audio => 8,
            T::AdjustmentData => return None,
        },
        Purpose8::Export => match version.resource_type {
            T::FullSizePhoto | T::FullSizeVideo => tier(0),
            T::FullSizePairedVideo => 2,
            T::Photo | T::Video | T::Audio => tier(3),
            T::AlternatePhoto => 5,
            T::PairedVideo => 6,
            T::AdjustmentBasePhoto | T::AdjustmentBaseVideo | T::AdjustmentBasePairedVideo => 7,
            T::AdjustmentData => return None,
        },
        Purpose8::Backup => match version.resource_type {
            T::FullSizePhoto | T::FullSizeVideo => {
                if version.edited {
                    2
                } else {
                    0
                }
            }
            T::AdjustmentBasePhoto | T::AdjustmentBaseVideo | T::AdjustmentBasePairedVideo => 1,
            T::Photo | T::Video | T::Audio => {
                if version.edited {
                    4
                } else {
                    3
                }
            }
            T::AlternatePhoto => 5,
            T::PairedVideo | T::FullSizePairedVideo => 6,
            T::AdjustmentData => 7,
        },
    };
    Some(rank)
}

/// Select the version a request wants. See the module
/// docs for the rules; the returned `Selection8`
/// explains the pick and keeps the whole fallback chain.
pub fn select_resource_version8(
    versions: &[ResourceVersion8],
    request: &ResourceRequest8,
) -> Result<Selection8, SelectionError8> {
    if versions.is_empty() {
        return Err(SelectionError8::NoVersions);
    }
    let adjustment_data = versions.iter().find(|v| {
        v.is_adjustment_data8()
            && request.editor_format_id.is_some()
            && v.format_id == request.editor_format_id
    });
    let adj_match = adjustment_data.is_some();

    let mut eligible: Vec<(u32, &ResourceVersion8)> = Vec::new();
    let mut rejected: Vec<(ResourceVersion8, String)> = Vec::new();
    let mut ideal_rank: Option<u32> = None;
    for version in versions {
        let Some(rank) = rank8(version, request, adj_match) else {
            rejected.push((
                version.clone(),
                format!("{:?} cannot serve {:?}", version.resource_type, request.purpose),
            ));
            continue;
        };
        ideal_rank = Some(ideal_rank.map_or(rank, |best| best.min(rank)));
        if version.requires_network8() && !request.allow_network {
            rejected.push((
                version.clone(),
                "requires network but the request forbids it".to_string(),
            ));
            continue;
        }
        if let Some(max) = request.max_bytes {
            if version.byte_size > max {
                rejected.push((
                    version.clone(),
                    format!("{} bytes exceeds max_bytes {max}", version.byte_size),
                ));
                continue;
            }
        }
        eligible.push((rank, version));
    }

    if eligible.is_empty() {
        let mut reasons: Vec<String> = rejected
            .iter()
            .map(|(v, why)| format!("{:?} ({} bytes): {why}", v.resource_type, v.byte_size))
            .collect();
        if reasons.is_empty() {
            reasons.push(format!("no version can serve {:?}", request.purpose));
        }
        return Err(SelectionError8::NoVersionSatisfies { reasons });
    }

    // Preference order: tier first. Within a tier, a
    // byte cap makes the pick the smallest version
    // satisfying the cap; without a cap the larger
    // version wins (more pixels is the better render,
    // and a network full-size pick is what gives
    // display its degraded-preview phase).
    let pixels = |v: &ResourceVersion8| v.pixel_width as u64 * v.pixel_height as u64;
    eligible.sort_by(|a, b| {
        let by_tier = a.0.cmp(&b.0);
        if by_tier != std::cmp::Ordering::Equal {
            return by_tier;
        }
        if request.max_bytes.is_some() {
            a.1.byte_size.cmp(&b.1.byte_size)
        } else {
            pixels(b.1)
                .cmp(&pixels(a.1))
                .then_with(|| b.1.byte_size.cmp(&a.1.byte_size))
        }
    });
    let (chosen_rank, chosen) = eligible[0];
    let fallback_chain: Vec<ResourceVersion8> =
        eligible.iter().map(|(_, v)| (*v).clone()).collect();
    let degraded = ideal_rank.map_or(false, |ideal| chosen_rank > ideal);

    let mut reason = match request.purpose {
        Purpose8::Display => {
            if request.prefer_edited && chosen.edited {
                "display prefers the edited render".to_string()
            } else {
                "display prefers the rendered version".to_string()
            }
        }
        Purpose8::Edit => {
            if adj_match && chosen.is_adjustment_base8() {
                "editor format matches the adjustment data; resuming from the adjustment base"
                    .to_string()
            } else if adj_match {
                "editor format matches the adjustment data; no adjustment base, using the full-size original"
                    .to_string()
            } else if request.editor_format_id.is_some() {
                "adjustment data format does not match this editor; starting from the full-size original"
                    .to_string()
            } else {
                "edit prefers the full-size original".to_string()
            }
        }
        Purpose8::Export => "export prefers the full-size version".to_string(),
        Purpose8::Backup => "backup prefers the full-size original".to_string(),
    };
    if degraded {
        if !request.allow_network {
            reason.push_str("; degraded fallback to a local version (network forbidden)");
        } else if request.max_bytes.is_some() {
            reason.push_str("; degraded fallback under max_bytes");
        } else {
            reason.push_str("; degraded fallback");
        }
    }

    Ok(Selection8 {
        chosen: chosen.clone(),
        fallback_chain,
        rejected,
        reason,
        degraded,
        adjustment_data: if request.purpose == Purpose8::Edit {
            adjustment_data.cloned()
        } else {
            None
        },
    })
}

/// Lifecycle state of one resource delivery.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeliveryState8 {
    NotStarted,
    InProgress,
    /// Progress is held: the chosen version needs the
    /// network and network access is currently revoked.
    Stalled,
    Delivered,
    Cancelled,
}

/// One event in a delivery's history.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeliveryEventKind8 {
    Started,
    /// The local preview delivered before the final
    /// version (display two-phase delivery).
    DegradedPreview,
    Progress,
    Stalled,
    Final,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DeliveryEvent8 {
    pub kind: DeliveryEventKind8,
    /// Progress fraction at the event, 0.0-1.0.
    pub fraction: f64,
    /// Bytes delivered by the event (preview or final).
    pub bytes: usize,
}

/// One resource request in flight: a chosen version,
/// an optional degraded preview for display, monotonic
/// progress over caller ticks, and a final byte count
/// or a cancellation.
#[derive(Debug, Clone)]
pub struct ResourceDelivery8 {
    chosen: ResourceVersion8,
    preview: Option<ResourceVersion8>,
    purpose: Purpose8,
    allow_network: bool,
    state: DeliveryState8,
    progress: f64,
    delivered_bytes: Option<usize>,
    preview_delivered: bool,
    events: Vec<DeliveryEvent8>,
}

impl ResourceDelivery8 {
    pub fn new8(
        chosen: ResourceVersion8,
        purpose: Purpose8,
        preview: Option<ResourceVersion8>,
        allow_network: bool,
    ) -> Self {
        Self {
            chosen,
            preview,
            purpose,
            allow_network,
            state: DeliveryState8::NotStarted,
            progress: 0.0,
            delivered_bytes: None,
            preview_delivered: false,
            events: Vec::new(),
        }
    }

    /// A delivery for a selection. For display, a local
    /// rendered version smaller than a network chosen
    /// version becomes the degraded preview delivered
    /// at start.
    pub fn from_selection8(
        selection: &Selection8,
        versions: &[ResourceVersion8],
        request: &ResourceRequest8,
    ) -> Self {
        let preview = if request.purpose == Purpose8::Display && selection.chosen.requires_network8()
        {
            let chosen_pixels =
                selection.chosen.pixel_width as u64 * selection.chosen.pixel_height as u64;
            versions
                .iter()
                .filter(|v| {
                    v.locally_available
                        && v.is_renderable8()
                        && matches!(
                            v.resource_type,
                            ResourceType5::Photo
                                | ResourceType5::Video
                                | ResourceType5::AlternatePhoto
                        )
                        && (v.pixel_width as u64 * v.pixel_height as u64) < chosen_pixels
                })
                .max_by_key(|v| v.pixel_width as u64 * v.pixel_height as u64)
                .cloned()
        } else {
            None
        };
        Self::new8(
            selection.chosen.clone(),
            request.purpose,
            preview,
            request.allow_network,
        )
    }

    pub fn state8(&self) -> DeliveryState8 {
        self.state
    }

    pub fn progress8(&self) -> f64 {
        self.progress
    }

    pub fn purpose8(&self) -> Purpose8 {
        self.purpose
    }

    pub fn chosen8(&self) -> &ResourceVersion8 {
        &self.chosen
    }

    pub fn events8(&self) -> &[DeliveryEvent8] {
        &self.events
    }

    pub fn preview_delivered8(&self) -> bool {
        self.preview_delivered
    }

    /// Final delivered byte count; `None` until the
    /// final delivery, and forever after a cancellation.
    pub fn delivered_bytes8(&self) -> Option<usize> {
        self.delivered_bytes
    }

    pub fn is_complete8(&self) -> bool {
        self.state == DeliveryState8::Delivered
    }

    /// Begin the request. A display preview is delivered
    /// immediately, before any progress.
    pub fn start8(&mut self) {
        if self.state != DeliveryState8::NotStarted {
            return;
        }
        self.state = DeliveryState8::InProgress;
        self.events.push(DeliveryEvent8 {
            kind: DeliveryEventKind8::Started,
            fraction: 0.0,
            bytes: 0,
        });
        if let Some(preview) = &self.preview {
            let bytes = preview.byte_size;
            self.preview_delivered = true;
            self.events.push(DeliveryEvent8 {
                kind: DeliveryEventKind8::DegradedPreview,
                fraction: 0.0,
                bytes,
            });
        }
    }

    /// Report progress. Fractions clamp to 0.0-1.0 and
    /// never move backwards; reaching 1.0 delivers the
    /// chosen version's bytes. While the chosen version
    /// needs a revoked network, progress stalls instead.
    pub fn progress_to8(&mut self, fraction: f64) {
        if !matches!(
            self.state,
            DeliveryState8::InProgress | DeliveryState8::Stalled
        ) {
            return;
        }
        if self.chosen.requires_network8() && !self.allow_network {
            if self.state != DeliveryState8::Stalled {
                self.state = DeliveryState8::Stalled;
                self.events.push(DeliveryEvent8 {
                    kind: DeliveryEventKind8::Stalled,
                    fraction: self.progress,
                    bytes: 0,
                });
            }
            return;
        }
        self.state = DeliveryState8::InProgress;
        let clamped = if fraction.is_finite() {
            fraction.clamp(0.0, 1.0)
        } else {
            self.progress
        };
        let next = self.progress.max(clamped);
        if next > self.progress {
            self.progress = next;
            self.events.push(DeliveryEvent8 {
                kind: DeliveryEventKind8::Progress,
                fraction: next,
                bytes: 0,
            });
        }
        if self.progress >= 1.0 {
            self.state = DeliveryState8::Delivered;
            self.delivered_bytes = Some(self.chosen.byte_size);
            self.events.push(DeliveryEvent8 {
                kind: DeliveryEventKind8::Final,
                fraction: 1.0,
                bytes: self.chosen.byte_size,
            });
        }
    }

    /// Advance progress by a step; the caller-tick form
    /// of `progress_to8`.
    pub fn tick8(&mut self, step: f64) {
        let target = self.progress + step;
        self.progress_to8(target);
    }

    /// Grant or revoke network access mid-flight.
    /// Revoking stalls a network delivery at its next
    /// tick; granting lets a stalled delivery resume.
    pub fn set_network_allowed8(&mut self, allowed: bool) {
        self.allow_network = allowed;
        if allowed && self.state == DeliveryState8::Stalled {
            self.state = DeliveryState8::InProgress;
        }
    }

    /// Cancel the request: progress stops where it is
    /// and no final delivery happens. A preview already
    /// delivered stays delivered.
    pub fn cancel8(&mut self) {
        if matches!(
            self.state,
            DeliveryState8::Delivered | DeliveryState8::Cancelled
        ) {
            return;
        }
        self.state = DeliveryState8::Cancelled;
        self.events.push(DeliveryEvent8 {
            kind: DeliveryEventKind8::Cancelled,
            fraction: self.progress,
            bytes: 0,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MediaSubtype, MediaType};

    fn version(
        resource_type: ResourceType5,
        byte_size: usize,
        locally_available: bool,
        edited: bool,
    ) -> ResourceVersion8 {
        ResourceVersion8::new8(
            resource_type,
            "public.jpeg",
            byte_size,
            4000,
            3000,
            locally_available,
            edited,
            None,
        )
    }

    fn edited_set() -> Vec<ResourceVersion8> {
        let mut data = version(ResourceType5::AdjustmentData, 512, true, false);
        data.uti = "public.data".to_string();
        data.format_id = Some("com.example.editor".to_string());
        vec![
            version(ResourceType5::Photo, 2_000_000, true, true),
            version(ResourceType5::Photo, 1_800_000, true, false),
            version(ResourceType5::FullSizePhoto, 8_000_000, false, true),
            version(ResourceType5::FullSizePhoto, 7_500_000, false, false),
            version(ResourceType5::AdjustmentBasePhoto, 7_500_000, true, false),
            data,
        ]
    }

    #[test]
    fn edit_with_matching_format_resumes_from_base() {
        let versions = edited_set();
        let request = ResourceRequest8::edit8(Some("com.example.editor"));
        let selection = select_resource_version8(&versions, &request).unwrap();
        assert_eq!(
            selection.chosen.resource_type,
            ResourceType5::AdjustmentBasePhoto
        );
        let data = selection.adjustment_data.expect("resumable adjustment data");
        assert_eq!(data.format_id.as_deref(), Some("com.example.editor"));
        assert!(!selection.degraded);
        assert_eq!(selection.fallback_chain[0], selection.chosen);
        assert!(selection.reason.contains("matches"));
    }

    #[test]
    fn edit_with_foreign_format_starts_from_original() {
        let versions = edited_set();
        let request = ResourceRequest8::edit8(Some("com.other.editor"));
        let selection = select_resource_version8(&versions, &request).unwrap();
        assert_eq!(
            selection.chosen.resource_type,
            ResourceType5::FullSizePhoto
        );
        assert!(!selection.chosen.edited);
        assert!(selection.adjustment_data.is_none());
        assert!(selection.reason.contains("does not match"));
    }

    #[test]
    fn display_prefers_edited_render_over_base() {
        let versions = edited_set();
        let selection =
            select_resource_version8(&versions, &ResourceRequest8::display8()).unwrap();
        assert_eq!(selection.chosen.resource_type, ResourceType5::Photo);
        assert!(selection.chosen.edited);
        assert_eq!(selection.chosen.byte_size, 2_000_000);

        let original = select_resource_version8(
            &versions,
            &ResourceRequest8::display8().with_prefer_edited8(false),
        )
        .unwrap();
        assert_eq!(original.chosen.resource_type, ResourceType5::Photo);
        assert!(!original.chosen.edited);
    }

    #[test]
    fn network_forbidden_falls_back_to_local_version() {
        let versions = vec![
            version(ResourceType5::FullSizePhoto, 8_000_000, false, true),
            version(ResourceType5::Photo, 400_000, true, true),
        ];
        let request = ResourceRequest8::export8().without_network8();
        let selection = select_resource_version8(&versions, &request).unwrap();
        assert_eq!(selection.chosen.resource_type, ResourceType5::Photo);
        assert!(selection.degraded);
        assert!(selection.reason.contains("degraded fallback"));
        assert_eq!(selection.rejected.len(), 1);
        assert!(selection.rejected[0].1.contains("network"));
    }

    #[test]
    fn max_bytes_filters_oversize_to_smallest_satisfying() {
        let versions = vec![
            version(ResourceType5::Photo, 5_000_000, true, true),
            version(ResourceType5::Photo, 800_000, true, true),
            version(ResourceType5::FullSizePhoto, 9_000_000, true, true),
        ];
        let request = ResourceRequest8::display8().with_max_bytes8(1_000_000);
        let selection = select_resource_version8(&versions, &request).unwrap();
        assert_eq!(selection.chosen.byte_size, 800_000);
        assert_eq!(selection.rejected.len(), 2);

        // Nothing fits: a typed refusal listing each reason.
        let err = select_resource_version8(
            &versions,
            &ResourceRequest8::display8().with_max_bytes8(100),
        )
        .unwrap_err();
        match err {
            SelectionError8::NoVersionSatisfies { reasons } => {
                assert_eq!(reasons.len(), 3);
                assert!(reasons.iter().all(|r| r.contains("max_bytes")));
            }
            other => panic!("unexpected {other:?}"),
        }
        assert_eq!(
            select_resource_version8(&[], &ResourceRequest8::display8()).unwrap_err(),
            SelectionError8::NoVersions
        );
    }

    #[test]
    fn export_and_backup_prefer_full_size() {
        let versions = edited_set();
        let export =
            select_resource_version8(&versions, &ResourceRequest8::export8()).unwrap();
        assert_eq!(export.chosen.resource_type, ResourceType5::FullSizePhoto);
        assert!(export.chosen.edited);
        let backup =
            select_resource_version8(&versions, &ResourceRequest8::backup8()).unwrap();
        assert_eq!(backup.chosen.resource_type, ResourceType5::FullSizePhoto);
        assert!(!backup.chosen.edited);
    }

    #[test]
    fn delivery_progress_is_monotonic_and_delivers_bytes() {
        let chosen = version(ResourceType5::FullSizePhoto, 8_000_000, false, true);
        let mut delivery =
            ResourceDelivery8::new8(chosen, Purpose8::Export, None, true);
        delivery.progress_to8(0.5); // not started: ignored
        assert_eq!(delivery.progress8(), 0.0);
        delivery.start8();
        delivery.progress_to8(0.4);
        delivery.progress_to8(0.2); // backwards: held
        assert_eq!(delivery.progress8(), 0.4);
        delivery.progress_to8(1.7); // clamps to complete
        assert_eq!(delivery.state8(), DeliveryState8::Delivered);
        assert_eq!(delivery.delivered_bytes8(), Some(8_000_000));
        let kinds: Vec<DeliveryEventKind8> =
            delivery.events8().iter().map(|e| e.kind).collect();
        assert_eq!(
            kinds,
            vec![
                DeliveryEventKind8::Started,
                DeliveryEventKind8::Progress,
                DeliveryEventKind8::Progress,
                DeliveryEventKind8::Final,
            ]
        );
    }

    #[test]
    fn delivery_cancel_stops_progress_without_delivery() {
        let chosen = version(ResourceType5::Photo, 2_000_000, true, true);
        let mut delivery =
            ResourceDelivery8::new8(chosen, Purpose8::Display, None, true);
        delivery.start8();
        delivery.progress_to8(0.6);
        delivery.cancel8();
        delivery.progress_to8(1.0);
        assert_eq!(delivery.state8(), DeliveryState8::Cancelled);
        assert_eq!(delivery.progress8(), 0.6);
        assert_eq!(delivery.delivered_bytes8(), None);
        assert_eq!(
            delivery.events8().last().unwrap().kind,
            DeliveryEventKind8::Cancelled
        );
    }

    #[test]
    fn display_delivery_is_two_phase_and_stalls_without_network() {
        let request = ResourceRequest8::display8();
        // A full-resolution Photo in iCloud plus a small
        // local render: display picks the network version
        // (more pixels) and previews the local one.
        let mut network_photo = version(ResourceType5::Photo, 8_000_000, false, true);
        network_photo.pixel_width = 4000;
        network_photo.pixel_height = 3000;
        let mut local_photo = version(ResourceType5::Photo, 300_000, true, true);
        local_photo.pixel_width = 800;
        local_photo.pixel_height = 600;
        let versions = vec![network_photo, local_photo];
        let selection = select_resource_version8(&versions, &request).unwrap();
        assert_eq!(selection.chosen.byte_size, 8_000_000);
        assert!(selection.chosen.requires_network8());
        let mut delivery =
            ResourceDelivery8::from_selection8(&selection, &versions, &request);
        delivery.start8();
        assert!(delivery.preview_delivered8());
        assert_eq!(delivery.events8()[1].kind, DeliveryEventKind8::DegradedPreview);
        assert_eq!(delivery.events8()[1].bytes, 300_000);

        delivery.set_network_allowed8(false);
        delivery.progress_to8(0.5);
        assert_eq!(delivery.state8(), DeliveryState8::Stalled);
        assert_eq!(delivery.progress8(), 0.0);
        delivery.set_network_allowed8(true);
        delivery.progress_to8(1.0);
        assert_eq!(delivery.state8(), DeliveryState8::Delivered);
        assert_eq!(delivery.delivered_bytes8(), Some(8_000_000));
        let kinds: Vec<DeliveryEventKind8> =
            delivery.events8().iter().map(|e| e.kind).collect();
        assert_eq!(
            kinds,
            vec![
                DeliveryEventKind8::Started,
                DeliveryEventKind8::DegradedPreview,
                DeliveryEventKind8::Stalled,
                DeliveryEventKind8::Progress,
                DeliveryEventKind8::Final,
            ]
        );
    }

    #[test]
    fn twenty_one_asset_requests_all_select() {
        // 7 assets x 3 requests each: every selection
        // succeeds, including offline display picks.
        let mut successes = 0;
        for i in 0..7u64 {
            let asset = PHAsset {
                id: i + 1,
                media_type: if i % 3 == 2 {
                    MediaType::Video
                } else {
                    MediaType::Image
                },
                media_subtype: if i % 2 == 0 {
                    MediaSubtype::PhotoLive
                } else {
                    MediaSubtype::None
                },
                width: 4000,
                height: 3000,
                creation_date: 0.0,
                image: None,
                is_favorite: false,
                is_hidden: false,
            };
            let versions =
                versions_for_asset8(&asset, i % 2 == 0, Some("com.example.editor"), false);
            let requests = [
                ResourceRequest8::display8(),
                ResourceRequest8::edit8(Some("com.example.editor")),
                ResourceRequest8::export8().without_network8(),
            ];
            for request in &requests {
                let selection = select_resource_version8(&versions, request)
                    .unwrap_or_else(|e| panic!("asset {} request {:?}: {e}", asset.id, request.purpose));
                assert_eq!(selection.fallback_chain[0], selection.chosen);
                successes += 1;
            }
        }
        assert_eq!(successes, 21);
    }
}
