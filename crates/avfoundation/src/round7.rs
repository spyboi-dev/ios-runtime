//! Round 7 additions (Milestone 89): AVAssetReader output
//! settings validation with normalized video and audio
//! settings, byte estimates, and a reader plan over an
//! asset's tracks; timed metadata extraction from
//! length-prefixed sample entries with grouping of
//! contiguous and overlapping samples; audio mix volume
//! automation with set-volume and ramp events and a
//! multi-track render with peak and clipping accounting;
//! and capture session preset negotiation over device
//! formats with fallback reasons.

use crate::round4::RampCurve4;
use crate::round6::{MetadataGroup6, MetadataItem6, TimeRange6, TimedMetadata6};
use crate::{AVAsset, TrackKind};

#[derive(Debug, Clone, PartialEq)]
pub enum Round7Error {
    Reader(String),
    Metadata(String),
    Mix(String),
    Capture(String),
}

pub type Round7Result<T> = Result<T, Round7Error>;

// ---------- reader output settings ----------

/// Video pixel formats a reader output can request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReaderPixelFormat7 {
    Bgra32,
    Rgba32,
    Rgb24,
    Gray8,
    Nv12,
    Yuv420Biplanar,
}

impl ReaderPixelFormat7 {
    pub fn is_planar7(&self) -> bool {
        matches!(self, ReaderPixelFormat7::Nv12 | ReaderPixelFormat7::Yuv420Biplanar)
    }

    fn packed_bytes_per_pixel(&self) -> u64 {
        match self {
            ReaderPixelFormat7::Bgra32 | ReaderPixelFormat7::Rgba32 => 4,
            ReaderPixelFormat7::Rgb24 => 3,
            ReaderPixelFormat7::Gray8 => 1,
            ReaderPixelFormat7::Nv12 | ReaderPixelFormat7::Yuv420Biplanar => 1,
        }
    }
}

/// How requested dimensions map onto the source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScalingMode7 {
    /// Stretch to exactly the requested size.
    Resize,
    /// Fit inside the requested size, preserving aspect.
    ResizeAspect,
    /// Fill the requested size, cropping the overflow.
    ResizeAspectFill,
}

/// Requested video output settings.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ReaderVideoSettings7 {
    pub pixel_format: ReaderPixelFormat7,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub scaling: ScalingMode7,
    pub frame_rate: Option<f64>,
}

/// Validated video settings with byte geometry.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NormalizedVideo7 {
    pub width: u32,
    pub height: u32,
    pub bytes_per_row: u64,
    pub bytes_per_frame: u64,
    pub frame_rate: f64,
    /// Source crop (x, y, width, height) for aspect-fill.
    pub crop: Option<(u32, u32, u32, u32)>,
}

fn align_up7(value: u64, alignment: u64) -> u64 {
    value.div_ceil(alignment) * alignment
}

fn even7(value: u32) -> u32 {
    if value % 2 == 0 { value } else { value + 1 }
}

/// Validate video output settings against a source size and
/// normalize them: missing dimensions derive from the
/// source aspect, aspect modes fit or fill, planar formats
/// require even dimensions, rows align to 64 bytes.
pub fn validate_video_settings7(
    settings: &ReaderVideoSettings7,
    source_width: u32,
    source_height: u32,
) -> Round7Result<NormalizedVideo7> {
    let bad = |m: String| Round7Error::Reader(m);
    if source_width == 0 || source_height == 0 {
        return Err(bad("source dimensions must be positive".into()));
    }
    let frame_rate = settings.frame_rate.unwrap_or(30.0);
    if !(frame_rate > 0.0) || frame_rate > 240.0 {
        return Err(bad(format!("frame rate {frame_rate} is out of range")));
    }
    for dim in [settings.width, settings.height].into_iter().flatten() {
        if dim == 0 || dim > 16384 {
            return Err(bad(format!("requested dimension {dim} is out of range")));
        }
    }
    let planar = settings.pixel_format.is_planar7();
    let mut crop = None;
    let (width, height) = match (settings.width, settings.height) {
        (None, None) => (source_width, source_height),
        (Some(w), None) => {
            let h = (w as f64 * source_height as f64 / source_width as f64).round() as u32;
            (w, h.max(1))
        }
        (None, Some(h)) => {
            let w = (h as f64 * source_width as f64 / source_height as f64).round() as u32;
            (w.max(1), h)
        }
        (Some(w), Some(h)) => match settings.scaling {
            ScalingMode7::Resize => (w, h),
            ScalingMode7::ResizeAspect => {
                let scale = (w as f64 / source_width as f64).min(h as f64 / source_height as f64);
                (
                    ((source_width as f64 * scale).round() as u32).max(1),
                    ((source_height as f64 * scale).round() as u32).max(1),
                )
            }
            ScalingMode7::ResizeAspectFill => {
                let scale = (w as f64 / source_width as f64).max(h as f64 / source_height as f64);
                let crop_w = ((w as f64 / scale).round() as u32).min(source_width).max(1);
                let crop_h = ((h as f64 / scale).round() as u32).min(source_height).max(1);
                crop = Some((
                    (source_width - crop_w) / 2,
                    (source_height - crop_h) / 2,
                    crop_w,
                    crop_h,
                ));
                (w, h)
            }
        },
    };
    let (width, height) = if planar {
        match (settings.width, settings.height) {
            (Some(w), _) if w % 2 == 1 => {
                return Err(bad(format!("planar format requires an even width, got {w}")));
            }
            (_, Some(h)) if h % 2 == 1 => {
                return Err(bad(format!("planar format requires an even height, got {h}")));
            }
            _ => (even7(width), even7(height)),
        }
    } else {
        (width, height)
    };
    let bytes_per_row = align_up7(width as u64 * settings.pixel_format.packed_bytes_per_pixel(), 64);
    let bytes_per_frame = if planar {
        let luma = bytes_per_row * height as u64;
        let chroma = align_up7(width as u64, 64) * (height as u64 / 2);
        luma + chroma
    } else {
        bytes_per_row * height as u64
    };
    Ok(NormalizedVideo7 {
        width,
        height,
        bytes_per_row,
        bytes_per_frame,
        frame_rate,
        crop,
    })
}

/// Requested audio output settings; `None` keeps the source
/// value.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ReaderAudioSettings7 {
    pub sample_rate: Option<f64>,
    pub channels: Option<u32>,
    pub bit_depth: Option<u32>,
    pub interleaved: bool,
    pub float: bool,
}

/// Validated audio settings with byte geometry.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NormalizedAudio7 {
    pub sample_rate: f64,
    pub channels: u32,
    pub bit_depth: u32,
    pub interleaved: bool,
    pub float: bool,
    pub bytes_per_sample: u64,
    pub bytes_per_frame: u64,
    pub resample_ratio: f64,
}

/// Validate audio output settings against the source rate
/// and channel count.
pub fn validate_audio_settings7(
    settings: &ReaderAudioSettings7,
    source_rate: f64,
    source_channels: u32,
) -> Round7Result<NormalizedAudio7> {
    let bad = |m: String| Round7Error::Reader(m);
    if !(source_rate > 0.0) || source_channels == 0 {
        return Err(bad("source audio format is invalid".into()));
    }
    let sample_rate = settings.sample_rate.unwrap_or(source_rate);
    if !(sample_rate >= 8000.0) || sample_rate > 192000.0 {
        return Err(bad(format!("sample rate {sample_rate} is out of range")));
    }
    let channels = settings.channels.unwrap_or(source_channels);
    if channels == 0 || channels > 32 {
        return Err(bad(format!("channel count {channels} is out of range")));
    }
    let bit_depth = settings.bit_depth.unwrap_or(16);
    if !matches!(bit_depth, 8 | 16 | 24 | 32) {
        return Err(bad(format!("bit depth {bit_depth} is not 8, 16, 24, or 32")));
    }
    if settings.float && bit_depth != 32 {
        return Err(bad("float samples require 32-bit depth".into()));
    }
    let bytes_per_sample = (bit_depth / 8) as u64;
    Ok(NormalizedAudio7 {
        sample_rate,
        channels,
        bit_depth,
        interleaved: settings.interleaved,
        float: settings.float,
        bytes_per_sample,
        bytes_per_frame: bytes_per_sample * channels as u64,
        resample_ratio: sample_rate / source_rate,
    })
}

/// Settings for one reader output.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum OutputSettings7 {
    Video(ReaderVideoSettings7),
    Audio(ReaderAudioSettings7),
}

/// One requested reader output over an asset track.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ReaderOutput7 {
    pub track_id: u32,
    pub settings: OutputSettings7,
    /// Source geometry for validation (video: width/height;
    /// audio: sample rate/channels packed as (rate, channels)).
    pub source_video: Option<(u32, u32)>,
    pub source_audio: Option<(f64, u32)>,
}

/// One output of a built reader plan.
#[derive(Debug, Clone, PartialEq)]
pub struct PlannedOutput7 {
    pub track_id: u32,
    pub kind: TrackKind,
    pub video: Option<NormalizedVideo7>,
    pub audio: Option<NormalizedAudio7>,
    pub estimated_bytes: u64,
}

/// A validated reader plan.
#[derive(Debug, Clone, PartialEq)]
pub struct ReaderPlan7 {
    pub outputs: Vec<PlannedOutput7>,
    pub time_range: TimeRange6,
    pub total_estimated_bytes: u64,
}

/// Build a reader plan: the asset must be loaded, every
/// output's track must exist with a matching kind, a track
/// may appear once, and the time range must start inside
/// the asset (its end clamps to the asset duration).
pub fn build_reader_plan7(
    asset: &AVAsset,
    outputs: &[ReaderOutput7],
    time_range: Option<TimeRange6>,
) -> Round7Result<ReaderPlan7> {
    let bad = |m: String| Round7Error::Reader(m);
    if !asset.loaded {
        return Err(bad("the asset is not loaded".into()));
    }
    if outputs.is_empty() {
        return Err(bad("a reader needs at least one output".into()));
    }
    let range = time_range.unwrap_or(TimeRange6 { start: 0.0, duration: asset.duration });
    if range.start < 0.0 || range.start >= asset.duration {
        return Err(bad(format!("time range starts at {} outside the asset", range.start)));
    }
    let duration = range.duration.min(asset.duration - range.start);
    let range = TimeRange6 { start: range.start, duration };
    let mut seen = std::collections::HashSet::new();
    let mut planned = Vec::new();
    for output in outputs {
        if !seen.insert(output.track_id) {
            return Err(bad(format!("track {} has two outputs", output.track_id)));
        }
        let track = asset
            .tracks
            .iter()
            .find(|t| t.id == output.track_id)
            .ok_or_else(|| bad(format!("track {} does not exist", output.track_id)))?;
        let planned_output = match (&output.settings, track.kind) {
            (OutputSettings7::Video(settings), TrackKind::Video) => {
                let (sw, sh) = output
                    .source_video
                    .ok_or_else(|| bad(format!("video output for track {} lacks source geometry", output.track_id)))?;
                let normalized = validate_video_settings7(settings, sw, sh)?;
                let frames = (duration * normalized.frame_rate).ceil() as u64;
                PlannedOutput7 {
                    track_id: output.track_id,
                    kind: track.kind,
                    video: Some(normalized),
                    audio: None,
                    estimated_bytes: normalized.bytes_per_frame * frames,
                }
            }
            (OutputSettings7::Audio(settings), TrackKind::Audio) => {
                let (rate, channels) = output
                    .source_audio
                    .ok_or_else(|| bad(format!("audio output for track {} lacks a source format", output.track_id)))?;
                let normalized = validate_audio_settings7(settings, rate, channels)?;
                let frames = (duration * normalized.sample_rate).ceil() as u64;
                PlannedOutput7 {
                    track_id: output.track_id,
                    kind: track.kind,
                    video: None,
                    audio: Some(normalized),
                    estimated_bytes: normalized.bytes_per_frame * frames,
                }
            }
            _ => {
                return Err(bad(format!(
                    "settings kind does not match track {}",
                    output.track_id
                )));
            }
        };
        planned.push(planned_output);
    }
    let total = planned.iter().map(|o| o.estimated_bytes).sum();
    Ok(ReaderPlan7 {
        outputs: planned,
        time_range: range,
        total_estimated_bytes: total,
    })
}

// ---------- timed metadata extraction ----------

/// A decoded metadata value.
#[derive(Debug, Clone, PartialEq)]
pub enum MetadataValue7 {
    Text(String),
    Number(f64),
    Integer(i64),
    Raw(Vec<u8>),
    Bool(bool),
}

/// One decoded metadata entry.
#[derive(Debug, Clone, PartialEq)]
pub struct MetadataEntry7 {
    pub identifier: String,
    pub locale: String,
    pub value: MetadataValue7,
}

/// One timed metadata sample: a payload of length-prefixed
/// entries at a presentation time.
#[derive(Debug, Clone, PartialEq)]
pub struct MetadataSample7 {
    pub pts: f64,
    pub duration: f64,
    pub payload: Vec<u8>,
}

/// A group of merged metadata entries over a time range.
#[derive(Debug, Clone, PartialEq)]
pub struct MetadataGroup7 {
    pub range: TimeRange6,
    pub entries: Vec<MetadataEntry7>,
    pub sample_count: usize,
}

fn pack_locale7(locale: &str) -> u16 {
    let bytes = locale.as_bytes();
    let letter = |i: usize| -> u16 {
        bytes
            .get(i)
            .map(|b| ((*b as u16).saturating_sub(0x60)) & 0x1f)
            .unwrap_or(0)
    };
    (letter(0) << 10) | (letter(1) << 5) | letter(2)
}

fn unpack_locale7(code: u16) -> String {
    if code == 0 {
        return "und".to_string();
    }
    let letter = |shift: u16| -> char {
        let value = (code >> shift) & 0x1f;
        if value == 0 {
            '\0'
        } else {
            (0x60 + value as u8) as char
        }
    };
    [letter(10), letter(5), letter(0)]
        .into_iter()
        .filter(|c| *c != '\0')
        .collect()
}

/// Encode one metadata entry (for building samples).
pub fn encode_metadata_entry7(identifier: &str, locale: &str, value: &MetadataValue7) -> Vec<u8> {
    let (data_type, payload): (u32, Vec<u8>) = match value {
        MetadataValue7::Text(text) => (0, text.as_bytes().to_vec()),
        MetadataValue7::Number(n) => (1, (*n as f32).to_be_bytes().to_vec()),
        MetadataValue7::Integer(i) => (2, (*i as i32).to_be_bytes().to_vec()),
        MetadataValue7::Raw(bytes) => (3, bytes.clone()),
        MetadataValue7::Bool(b) => (4, vec![*b as u8]),
    };
    let total = 4 + 4 + 4 + 2 + payload.len();
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(&(total as u32).to_be_bytes());
    let mut id = [0u8; 4];
    let id_bytes = identifier.as_bytes();
    id[..id_bytes.len().min(4)].copy_from_slice(&id_bytes[..id_bytes.len().min(4)]);
    out.extend_from_slice(&id);
    out.extend_from_slice(&data_type.to_be_bytes());
    out.extend_from_slice(&pack_locale7(locale).to_be_bytes());
    out.extend_from_slice(&payload);
    out
}

/// Parse a metadata sample payload: entries of
/// [u32 total length][4-byte identifier][u32 data type]
/// [u16 packed locale][value]. Lengths are strict.
pub fn parse_metadata_sample7(sample: &MetadataSample7) -> Round7Result<Vec<MetadataEntry7>> {
    let bad = |m: String| Round7Error::Metadata(m);
    if sample.duration < 0.0 || !sample.pts.is_finite() {
        return Err(bad("sample timing is invalid".into()));
    }
    let bytes = &sample.payload;
    let mut entries = Vec::new();
    let mut at = 0usize;
    while at < bytes.len() {
        if at + 14 > bytes.len() {
            return Err(bad(format!("truncated entry header at {at}")));
        }
        let total = u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
        if total < 14 || at + total > bytes.len() {
            return Err(bad(format!("entry length {total} at {at} is invalid")));
        }
        let identifier = String::from_utf8_lossy(&bytes[at + 4..at + 8])
            .trim_end_matches('\0')
            .to_string();
        let data_type = u32::from_be_bytes(bytes[at + 8..at + 12].try_into().unwrap());
        let locale = unpack_locale7(u16::from_be_bytes(bytes[at + 12..at + 14].try_into().unwrap()));
        let payload = &bytes[at + 14..at + total];
        let value = match data_type {
            0 => MetadataValue7::Text(
                String::from_utf8(payload.to_vec())
                    .map_err(|_| bad(format!("entry {identifier} is not valid UTF-8")))?,
            ),
            1 => {
                if payload.len() != 4 {
                    return Err(bad(format!("number entry {identifier} needs 4 bytes")));
                }
                MetadataValue7::Number(f32::from_be_bytes(payload.try_into().unwrap()) as f64)
            }
            2 => {
                if payload.len() != 4 {
                    return Err(bad(format!("integer entry {identifier} needs 4 bytes")));
                }
                MetadataValue7::Integer(i32::from_be_bytes(payload.try_into().unwrap()) as i64)
            }
            3 => MetadataValue7::Raw(payload.to_vec()),
            4 => {
                if payload.len() != 1 {
                    return Err(bad(format!("bool entry {identifier} needs 1 byte")));
                }
                MetadataValue7::Bool(payload[0] != 0)
            }
            other => return Err(bad(format!("unknown data type {other}"))),
        };
        entries.push(MetadataEntry7 { identifier, locale, value });
        at += total;
    }
    Ok(entries)
}

/// Group timed metadata samples: samples that overlap or
/// touch merge into one group whose range is their union;
/// within a group, a later entry with the same identifier
/// and locale replaces the earlier one.
pub fn extract_metadata_groups7(samples: &[MetadataSample7]) -> Round7Result<Vec<MetadataGroup7>> {
    let mut ordered: Vec<&MetadataSample7> = samples.iter().collect();
    ordered.sort_by(|a, b| a.pts.partial_cmp(&b.pts).unwrap_or(std::cmp::Ordering::Equal));
    let mut groups: Vec<MetadataGroup7> = Vec::new();
    for sample in ordered {
        let entries = parse_metadata_sample7(sample)?;
        let sample_end = sample.pts + sample.duration;
        match groups.last_mut() {
            Some(group) if sample.pts <= group.range.end() + 1e-6 => {
                let new_end = group.range.end().max(sample_end);
                group.range.duration = new_end - group.range.start;
                group.sample_count += 1;
                for entry in entries {
                    match group
                        .entries
                        .iter_mut()
                        .find(|e| e.identifier == entry.identifier && e.locale == entry.locale)
                    {
                        Some(existing) => existing.value = entry.value,
                        None => group.entries.push(entry),
                    }
                }
            }
            _ => groups.push(MetadataGroup7 {
                range: TimeRange6 { start: sample.pts, duration: sample.duration },
                entries,
                sample_count: 1,
            }),
        }
    }
    Ok(groups)
}

/// Entries active at time `t` across all groups.
pub fn metadata_entries_at7<'a>(groups: &'a [MetadataGroup7], t: f64) -> Vec<&'a MetadataEntry7> {
    groups
        .iter()
        .filter(|g| g.range.contains(t))
        .flat_map(|g| g.entries.iter())
        .collect()
}

/// Convert groups to the round-6 timed metadata model.
pub fn to_timed_metadata6_7(groups: &[MetadataGroup7]) -> TimedMetadata6 {
    TimedMetadata6 {
        groups: groups
            .iter()
            .map(|group| MetadataGroup6 {
                range: group.range,
                items: group
                    .entries
                    .iter()
                    .map(|entry| MetadataItem6 {
                        key: entry.identifier.clone(),
                        value: match &entry.value {
                            MetadataValue7::Text(text) => text.clone(),
                            MetadataValue7::Number(n) => n.to_string(),
                            MetadataValue7::Integer(i) => i.to_string(),
                            MetadataValue7::Raw(bytes) => format!("<{} bytes>", bytes.len()),
                            MetadataValue7::Bool(b) => b.to_string(),
                        },
                    })
                    .collect(),
            })
            .collect(),
    }
}

// ---------- audio mix automation ----------

/// One volume automation event.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AutomationEvent7 {
    SetVolume { time: f64, volume: f64 },
    Ramp { start: f64, end: f64, from: f64, to: f64, curve: RampCurve4 },
}

impl AutomationEvent7 {
    fn start_time(&self) -> f64 {
        match *self {
            AutomationEvent7::SetVolume { time, .. } => time,
            AutomationEvent7::Ramp { start, .. } => start,
        }
    }

    fn end_time(&self) -> f64 {
        match *self {
            AutomationEvent7::SetVolume { time, .. } => time,
            AutomationEvent7::Ramp { end, .. } => end,
        }
    }
}

/// A validated volume automation lane.
#[derive(Debug, Clone, PartialEq)]
pub struct VolumeAutomation7 {
    events: Vec<AutomationEvent7>,
}

impl VolumeAutomation7 {
    /// Events must be time-ordered, ramps must not overlap,
    /// a set-volume may not land inside a ramp, and volumes
    /// stay within 0..=1.
    pub fn new(events: Vec<AutomationEvent7>) -> Round7Result<Self> {
        let bad = |m: String| Round7Error::Mix(m);
        let check_volume = |v: f64| -> Round7Result<()> {
            if !(0.0..=1.0).contains(&v) {
                return Err(bad(format!("volume {v} is outside 0..=1")));
            }
            Ok(())
        };
        let mut previous_end = f64::NEG_INFINITY;
        for event in &events {
            match *event {
                AutomationEvent7::SetVolume { time, volume } => {
                    check_volume(volume)?;
                    if time < previous_end {
                        return Err(bad(format!("set-volume at {time} lands inside a ramp")));
                    }
                }
                AutomationEvent7::Ramp { start, end, from, to, .. } => {
                    check_volume(from)?;
                    check_volume(to)?;
                    if end <= start {
                        return Err(bad("a ramp must end after it starts".into()));
                    }
                    if start < previous_end {
                        return Err(bad("ramps overlap or are out of order".into()));
                    }
                }
            }
            previous_end = event.end_time();
        }
        Ok(Self { events })
    }

    pub fn constant7(volume: f64) -> Round7Result<Self> {
        Self::new(vec![AutomationEvent7::SetVolume { time: 0.0, volume }])
    }

    /// The gain at time `t`. Before the first event the gain
    /// is 1.0; a set-volume holds until the next event; a
    /// ramp interpolates along its curve.
    pub fn gain_at7(&self, t: f64) -> f64 {
        let mut gain = 1.0;
        for event in &self.events {
            if t < event.start_time() {
                break;
            }
            match *event {
                AutomationEvent7::SetVolume { volume, .. } => gain = volume,
                AutomationEvent7::Ramp { start, end, from, to, curve } => {
                    if t >= end {
                        gain = to;
                    } else {
                        let position = (t - start) / (end - start);
                        return from + (to - from) * curve.gain(position);
                    }
                }
            }
        }
        gain
    }
}

/// The result of rendering a mix.
#[derive(Debug, Clone, PartialEq)]
pub struct MixRender7 {
    pub samples: Vec<f32>,
    pub peak: f32,
    pub clipped_samples: usize,
    pub per_track_peak: Vec<f32>,
}

/// Render tracks (samples plus automation) at `sample_rate`
/// into one mix. The output clamps to [-1, 1]; the peak and
/// clip count describe the pre-clamp sum.
pub fn render_mix7(
    tracks: &[(Vec<f32>, VolumeAutomation7)],
    sample_rate: f64,
) -> Round7Result<MixRender7> {
    let bad = |m: String| Round7Error::Mix(m);
    if tracks.is_empty() {
        return Err(bad("a mix needs at least one track".into()));
    }
    if !(sample_rate > 0.0) {
        return Err(bad("sample rate must be positive".into()));
    }
    let length = tracks.iter().map(|(samples, _)| samples.len()).max().unwrap_or(0);
    let mut mix = vec![0.0f32; length];
    let mut per_track_peak = Vec::with_capacity(tracks.len());
    for (samples, automation) in tracks {
        let mut peak = 0.0f32;
        for (index, sample) in samples.iter().enumerate() {
            let gain = automation.gain_at7(index as f64 / sample_rate) as f32;
            let value = sample * gain;
            peak = peak.max(value.abs());
            mix[index] += value;
        }
        per_track_peak.push(peak);
    }
    let mut peak = 0.0f32;
    let mut clipped = 0usize;
    for sample in &mut mix {
        peak = peak.max(sample.abs());
        if sample.abs() > 1.0 {
            clipped += 1;
            *sample = sample.clamp(-1.0, 1.0);
        }
    }
    Ok(MixRender7 {
        samples: mix,
        peak,
        clipped_samples: clipped,
        per_track_peak,
    })
}

// ---------- capture preset negotiation ----------

/// Capture session presets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapturePreset7 {
    Photo,
    High,
    Medium,
    Low,
    Q640x480,
    Q1280x720,
    Q1920x1080,
    Q3840x2160,
    InputPriority,
}

/// What a preset asks of a device format.
#[derive(Debug, Clone, PartialEq)]
pub struct PresetRequirements7 {
    pub min_width: u32,
    pub min_height: u32,
    pub target_fps: f64,
    pub prefer_hdr: bool,
    pub prefer_stabilization: bool,
    pub prefer_binned: bool,
}

/// The requirements of a preset.
pub fn preset_requirements7(preset: CapturePreset7) -> PresetRequirements7 {
    match preset {
        CapturePreset7::Photo => PresetRequirements7 {
            min_width: 1920,
            min_height: 1080,
            target_fps: 30.0,
            prefer_hdr: true,
            prefer_stabilization: true,
            prefer_binned: false,
        },
        CapturePreset7::High => PresetRequirements7 {
            min_width: 1280,
            min_height: 720,
            target_fps: 30.0,
            prefer_hdr: true,
            prefer_stabilization: true,
            prefer_binned: false,
        },
        CapturePreset7::Medium => PresetRequirements7 {
            min_width: 640,
            min_height: 480,
            target_fps: 30.0,
            prefer_hdr: false,
            prefer_stabilization: false,
            prefer_binned: false,
        },
        CapturePreset7::Low => PresetRequirements7 {
            min_width: 320,
            min_height: 240,
            target_fps: 15.0,
            prefer_hdr: false,
            prefer_stabilization: false,
            prefer_binned: true,
        },
        CapturePreset7::Q640x480 => PresetRequirements7 {
            min_width: 640,
            min_height: 480,
            target_fps: 30.0,
            prefer_hdr: false,
            prefer_stabilization: false,
            prefer_binned: false,
        },
        CapturePreset7::Q1280x720 => PresetRequirements7 {
            min_width: 1280,
            min_height: 720,
            target_fps: 30.0,
            prefer_hdr: false,
            prefer_stabilization: true,
            prefer_binned: false,
        },
        CapturePreset7::Q1920x1080 => PresetRequirements7 {
            min_width: 1920,
            min_height: 1080,
            target_fps: 30.0,
            prefer_hdr: true,
            prefer_stabilization: true,
            prefer_binned: false,
        },
        CapturePreset7::Q3840x2160 => PresetRequirements7 {
            min_width: 3840,
            min_height: 2160,
            target_fps: 30.0,
            prefer_hdr: true,
            prefer_stabilization: true,
            prefer_binned: false,
        },
        CapturePreset7::InputPriority => PresetRequirements7 {
            min_width: 0,
            min_height: 0,
            target_fps: 30.0,
            prefer_hdr: false,
            prefer_stabilization: false,
            prefer_binned: false,
        },
    }
}

/// One device capture format.
#[derive(Debug, Clone, PartialEq)]
pub struct DeviceFormat7 {
    pub width: u32,
    pub height: u32,
    pub min_fps: f64,
    pub max_fps: f64,
    pub pixel_formats: Vec<String>,
    pub hdr: bool,
    pub stabilization: bool,
    pub binned: bool,
    pub is_video: bool,
}

/// The outcome of a preset negotiation.
#[derive(Debug, Clone, PartialEq)]
pub struct Negotiation7 {
    pub format_index: usize,
    pub frame_rate: f64,
    /// Frame duration as a reduced (numerator, denominator).
    pub frame_duration: (u32, u32),
    pub upscaled: bool,
    pub crop_fraction: f64,
    pub score: f64,
    pub fallback_reasons: Vec<String>,
}

fn gcd7(a: u32, b: u32) -> u32 {
    if b == 0 { a } else { gcd7(b, a % b) }
}

fn frame_duration7(fps: f64) -> (u32, u32) {
    let denominator = (fps * 1000.0).round() as u32;
    let numerator = 1000u32;
    let divisor = gcd7(numerator, denominator).max(1);
    (numerator / divisor, denominator / divisor)
}

/// Negotiate a preset against device formats. Candidates
/// must be video formats whose fps range covers a usable
/// rate; the score prefers formats meeting the preset size
/// with the least excess area, then HDR, stabilization, and
/// binning preferences. When nothing meets the size, the
/// largest format wins and the result is marked upscaled
/// with the reason recorded.
pub fn negotiate_preset7(
    preset: CapturePreset7,
    formats: &[DeviceFormat7],
) -> Round7Result<Negotiation7> {
    let bad = |m: String| Round7Error::Capture(m);
    let requirements = preset_requirements7(preset);
    let mut best: Option<(usize, f64, f64, bool, f64)> = None;
    let mut reasons: Vec<String> = Vec::new();
    for (index, format) in formats.iter().enumerate() {
        if !format.is_video {
            reasons.push(format!("format {index} is not a video format"));
            continue;
        }
        if format.max_fps < requirements.target_fps && format.max_fps < 15.0 {
            reasons.push(format!("format {index} tops out at {} fps", format.max_fps));
            continue;
        }
        let meets_size = format.width >= requirements.min_width && format.height >= requirements.min_height;
        let frame_rate = requirements.target_fps.clamp(format.min_fps, format.max_fps);
        let preset_area = (requirements.min_width.max(1) as f64) * (requirements.min_height.max(1) as f64);
        let area = format.width as f64 * format.height as f64;
        let excess = if meets_size { (area / preset_area - 1.0).max(0.0) } else { 10.0 };
        let mut score = 100.0 - excess * 10.0;
        if requirements.prefer_hdr && format.hdr {
            score += 5.0;
        }
        if requirements.prefer_stabilization && format.stabilization {
            score += 5.0;
        }
        if requirements.prefer_binned && format.binned {
            score += 3.0;
        }
        if frame_rate < requirements.target_fps {
            score -= (requirements.target_fps - frame_rate) * 2.0;
        }
        // Crop fraction: how much of the format the preset
        // aspect discards.
        let format_aspect = format.width as f64 / format.height.max(1) as f64;
        let preset_aspect = requirements.min_width.max(1) as f64 / requirements.min_height.max(1) as f64;
        let crop_fraction = if format_aspect > preset_aspect {
            1.0 - preset_aspect / format_aspect
        } else {
            1.0 - format_aspect / preset_aspect
        };
        let candidate = (index, score, frame_rate, !meets_size, crop_fraction);
        let better = match &best {
            None => true,
            Some((_, best_score, _, _, _)) => score > *best_score,
        };
        if better {
            best = Some(candidate);
        }
    }
    let (index, score, frame_rate, upscaled, crop_fraction) =
        best.ok_or_else(|| bad("no usable video format".into()))?;
    if upscaled {
        reasons.push(format!(
            "no format reaches {}x{}; format {index} will be upscaled",
            requirements.min_width, requirements.min_height
        ));
    }
    Ok(Negotiation7 {
        format_index: index,
        frame_rate,
        frame_duration: frame_duration7(frame_rate),
        upscaled,
        crop_fraction,
        score,
        fallback_reasons: reasons,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AVAssetTrack;

    #[test]
    fn video_settings_normalize() {
        let settings = ReaderVideoSettings7 {
            pixel_format: ReaderPixelFormat7::Bgra32,
            width: Some(640),
            height: Some(640),
            scaling: ScalingMode7::ResizeAspect,
            frame_rate: None,
        };
        let normalized = validate_video_settings7(&settings, 1920, 1080).unwrap();
        assert_eq!((normalized.width, normalized.height), (640, 360));
        assert_eq!(normalized.bytes_per_row, 2560);
        assert_eq!(normalized.bytes_per_frame, 2560 * 360);
        // Aspect fill crops the source center.
        let settings = ReaderVideoSettings7 { scaling: ScalingMode7::ResizeAspectFill, ..settings };
        let normalized = validate_video_settings7(&settings, 1920, 1080).unwrap();
        assert_eq!((normalized.width, normalized.height), (640, 640));
        assert_eq!(normalized.crop, Some((420, 0, 1080, 1080)));
        // One dimension derives the other.
        let settings = ReaderVideoSettings7 {
            pixel_format: ReaderPixelFormat7::Nv12,
            width: Some(1280),
            height: None,
            scaling: ScalingMode7::Resize,
            frame_rate: Some(60.0),
        };
        let normalized = validate_video_settings7(&settings, 1920, 1080).unwrap();
        assert_eq!((normalized.width, normalized.height), (1280, 720));
        assert_eq!(normalized.bytes_per_frame, 1280 * 720 + 1280 * 360);
        // Odd explicit dimensions are refused for planar formats.
        let settings = ReaderVideoSettings7 { width: Some(1279), ..settings };
        assert!(validate_video_settings7(&settings, 1920, 1080).is_err());
    }

    #[test]
    fn audio_settings_normalize() {
        let settings = ReaderAudioSettings7 {
            sample_rate: Some(48000.0),
            channels: Some(2),
            bit_depth: Some(24),
            interleaved: true,
            float: false,
        };
        let normalized = validate_audio_settings7(&settings, 44100.0, 1).unwrap();
        assert_eq!(normalized.bytes_per_frame, 6);
        assert!((normalized.resample_ratio - 48000.0 / 44100.0).abs() < 1e-9);
        let bad = ReaderAudioSettings7 { bit_depth: Some(12), ..settings };
        assert!(validate_audio_settings7(&bad, 44100.0, 1).is_err());
        let bad = ReaderAudioSettings7 { float: true, bit_depth: Some(16), ..settings };
        assert!(validate_audio_settings7(&bad, 44100.0, 1).is_err());
    }

    fn loaded_asset() -> AVAsset {
        let mut asset = AVAsset::new(
            10.0,
            vec![
                AVAssetTrack { id: 1, kind: TrackKind::Video, duration: 10.0 },
                AVAssetTrack { id: 2, kind: TrackKind::Audio, duration: 10.0 },
            ],
        );
        asset.load();
        asset
    }

    #[test]
    fn reader_plan_builds_and_estimates() {
        let asset = loaded_asset();
        let outputs = vec![
            ReaderOutput7 {
                track_id: 1,
                settings: OutputSettings7::Video(ReaderVideoSettings7 {
                    pixel_format: ReaderPixelFormat7::Bgra32,
                    width: Some(1280),
                    height: Some(720),
                    scaling: ScalingMode7::Resize,
                    frame_rate: Some(30.0),
                }),
                source_video: Some((1920, 1080)),
                source_audio: None,
            },
            ReaderOutput7 {
                track_id: 2,
                settings: OutputSettings7::Audio(ReaderAudioSettings7 {
                    sample_rate: None,
                    channels: None,
                    bit_depth: None,
                    interleaved: true,
                    float: false,
                }),
                source_video: None,
                source_audio: Some((48000.0, 2)),
            },
        ];
        let plan = build_reader_plan7(&asset, &outputs, Some(TimeRange6 { start: 2.0, duration: 100.0 })).unwrap();
        // The range end clamps to the asset duration.
        assert_eq!(plan.time_range.duration, 8.0);
        let video = plan.outputs[0].video.unwrap();
        assert_eq!(plan.outputs[0].estimated_bytes, video.bytes_per_frame * 240);
        assert_eq!(plan.outputs[1].estimated_bytes, 4 * 48000 * 8);
        assert_eq!(plan.total_estimated_bytes, plan.outputs.iter().map(|o| o.estimated_bytes).sum::<u64>());
        // Duplicate tracks, missing tracks, and kind
        // mismatches are refused.
        let dup = vec![outputs[0], outputs[0]];
        assert!(build_reader_plan7(&asset, &dup, None).is_err());
        let missing = vec![ReaderOutput7 { track_id: 9, ..outputs[0] }];
        assert!(build_reader_plan7(&asset, &missing, None).is_err());
        let mismatch = vec![ReaderOutput7 { track_id: 2, ..outputs[0] }];
        assert!(build_reader_plan7(&asset, &mismatch, None).is_err());
        let unloaded = AVAsset::new(10.0, vec![]);
        assert!(build_reader_plan7(&unloaded, &outputs, None).is_err());
    }

    fn sample(pts: f64, duration: f64, entries: &[(&str, &str, MetadataValue7)]) -> MetadataSample7 {
        let mut payload = Vec::new();
        for (id, locale, value) in entries {
            payload.extend_from_slice(&encode_metadata_entry7(id, locale, value));
        }
        MetadataSample7 { pts, duration, payload }
    }

    #[test]
    fn metadata_samples_parse_and_group() {
        let samples = vec![
            sample(0.0, 2.0, &[("titl", "eng", MetadataValue7::Text("Intro".into())), ("rate", "eng", MetadataValue7::Number(4.5))]),
            // Overlapping sample replaces the title.
            sample(1.5, 2.0, &[("titl", "eng", MetadataValue7::Text("Main".into()))]),
            sample(5.0, 1.0, &[("flag", "und", MetadataValue7::Bool(true)), ("num", "fra", MetadataValue7::Integer(-7))]),
        ];
        let groups = extract_metadata_groups7(&samples).unwrap();
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].range, TimeRange6 { start: 0.0, duration: 3.5 });
        assert_eq!(groups[0].sample_count, 2);
        let title = groups[0].entries.iter().find(|e| e.identifier == "titl").unwrap();
        assert_eq!(title.value, MetadataValue7::Text("Main".into()));
        assert_eq!(groups[0].entries.len(), 2);
        let at = metadata_entries_at7(&groups, 5.5);
        assert_eq!(at.len(), 2);
        assert!(at.iter().any(|e| e.locale == "fra" && e.value == MetadataValue7::Integer(-7)));
        let timed = to_timed_metadata6_7(&groups);
        assert_eq!(timed.items_at(1.0).len(), 2);
        // Corrupt payloads are refused.
        let mut corrupt = sample(0.0, 1.0, &[("x", "eng", MetadataValue7::Text("y".into()))]);
        corrupt.payload[3] = 200;
        assert!(parse_metadata_sample7(&corrupt).is_err());
        let truncated = MetadataSample7 { pts: 0.0, duration: 1.0, payload: vec![0, 0, 0] };
        assert!(parse_metadata_sample7(&truncated).is_err());
    }

    #[test]
    fn metadata_groups_count_21() {
        let samples: Vec<MetadataSample7> = (0..21)
            .map(|i| sample(i as f64 * 2.0, 1.0, &[("idx", "eng", MetadataValue7::Integer(i))]))
            .collect();
        let groups = extract_metadata_groups7(&samples).unwrap();
        assert_eq!(groups.len(), 21);
    }

    #[test]
    fn volume_automation_gains() {
        let automation = VolumeAutomation7::new(vec![
            AutomationEvent7::SetVolume { time: 0.0, volume: 0.5 },
            AutomationEvent7::Ramp { start: 1.0, end: 2.0, from: 0.5, to: 1.0, curve: RampCurve4::Linear },
            AutomationEvent7::SetVolume { time: 3.0, volume: 0.25 },
        ])
        .unwrap();
        assert_eq!(automation.gain_at7(0.0), 0.5);
        assert_eq!(automation.gain_at7(0.5), 0.5);
        assert_eq!(automation.gain_at7(1.5), 0.75);
        assert_eq!(automation.gain_at7(2.5), 1.0);
        assert_eq!(automation.gain_at7(4.0), 0.25);
        // Before any event the gain is unity.
        let late = VolumeAutomation7::new(vec![AutomationEvent7::SetVolume { time: 2.0, volume: 0.0 }]).unwrap();
        assert_eq!(late.gain_at7(1.0), 1.0);
        // Overlapping ramps and out-of-range volumes fail.
        assert!(VolumeAutomation7::new(vec![
            AutomationEvent7::Ramp { start: 0.0, end: 2.0, from: 0.0, to: 1.0, curve: RampCurve4::Linear },
            AutomationEvent7::Ramp { start: 1.0, end: 3.0, from: 1.0, to: 0.0, curve: RampCurve4::Linear },
        ])
        .is_err());
        assert!(VolumeAutomation7::new(vec![AutomationEvent7::SetVolume { time: 0.0, volume: 1.5 }]).is_err());
    }

    #[test]
    fn mix_render_peaks_and_clips() {
        let rate = 100.0;
        let loud = VolumeAutomation7::constant7(1.0).unwrap();
        let quiet = VolumeAutomation7::new(vec![
            AutomationEvent7::Ramp { start: 0.0, end: 0.1, from: 0.0, to: 1.0, curve: RampCurve4::Linear },
        ])
        .unwrap();
        let render = render_mix7(
            &[
                (vec![0.8f32; 10], loud),
                (vec![0.8f32; 10], quiet),
            ],
            rate,
        )
        .unwrap();
        assert_eq!(render.samples.len(), 10);
        assert_eq!(render.samples[0], 0.8);
        // Last sample: 0.8 + 0.8 * 0.9 = 1.52 pre-clamp.
        assert!((render.peak - 1.52).abs() < 0.01);
        assert!(render.clipped_samples > 0);
        assert_eq!(render.samples[9], 1.0);
        assert_eq!(render.per_track_peak[0], 0.8);
        assert!(render_mix7(&[], rate).is_err());
    }

    fn format(width: u32, height: u32, max_fps: f64, hdr: bool, stab: bool, binned: bool) -> DeviceFormat7 {
        DeviceFormat7 {
            width,
            height,
            min_fps: 1.0,
            max_fps,
            pixel_formats: vec!["420f".into()],
            hdr,
            stabilization: stab,
            binned,
            is_video: true,
        }
    }

    #[test]
    fn preset_negotiation_picks_and_falls_back() {
        let formats = vec![
            format(640, 480, 30.0, false, false, true),
            format(1920, 1080, 30.0, false, false, false),
            format(1920, 1080, 60.0, true, true, false),
            format(3840, 2160, 30.0, true, true, false),
        ];
        let negotiated = negotiate_preset7(CapturePreset7::Q1920x1080, &formats).unwrap();
        assert_eq!(negotiated.format_index, 2);
        assert!(!negotiated.upscaled);
        assert_eq!(negotiated.frame_duration, (1, 30));
        assert_eq!(negotiated.crop_fraction, 0.0);
        // Low prefers the binned small format.
        let negotiated = negotiate_preset7(CapturePreset7::Low, &formats).unwrap();
        assert_eq!(negotiated.format_index, 0);
        // 4K on a 1080p-only device falls back with a reason.
        let small = vec![format(1920, 1080, 30.0, false, false, false)];
        let negotiated = negotiate_preset7(CapturePreset7::Q3840x2160, &small).unwrap();
        assert!(negotiated.upscaled);
        assert!(negotiated.fallback_reasons.iter().any(|r| r.contains("upscaled")));
        // No video formats at all is an error.
        let mut audio_only = format(0, 0, 0.0, false, false, false);
        audio_only.is_video = false;
        assert!(negotiate_preset7(CapturePreset7::High, &[audio_only]).is_err());
        // Frame duration reduces.
        assert_eq!(frame_duration7(29.97), (100, 2997));
    }
}
