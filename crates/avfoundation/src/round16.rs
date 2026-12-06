//! Round 16: audio session routing, video composition
//! instructions, timed metadata groups, and depth data
//! conversion.

use std::collections::BTreeMap;
use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum Round16Error {
    Session(String),
    Composition(String),
    Metadata(String),
    Depth(String),
}

impl fmt::Display for Round16Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Round16Error::Session(m) => write!(f, "audio session: {m}"),
            Round16Error::Composition(m) => write!(f, "video composition: {m}"),
            Round16Error::Metadata(m) => write!(f, "metadata: {m}"),
            Round16Error::Depth(m) => write!(f, "depth data: {m}"),
        }
    }
}

impl std::error::Error for Round16Error {}

pub type Round16Result<T> = Result<T, Round16Error>;

fn err_session(msg: &str) -> Round16Error {
    Round16Error::Session(msg.to_string())
}
fn err_composition(msg: &str) -> Round16Error {
    Round16Error::Composition(msg.to_string())
}
fn err_metadata(msg: &str) -> Round16Error {
    Round16Error::Metadata(msg.to_string())
}
fn err_depth(msg: &str) -> Round16Error {
    Round16Error::Depth(msg.to_string())
}

// ---------------------------------------------------------------------
// Audio session routing (AVAudioSession)

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioCategory16 {
    Ambient,
    SoloAmbient,
    Playback,
    Record,
    PlayAndRecord,
    MultiRoute,
}

impl AudioCategory16 {
    pub fn allows_recording16(&self) -> bool {
        matches!(
            self,
            AudioCategory16::Record
                | AudioCategory16::PlayAndRecord
                | AudioCategory16::MultiRoute
        )
    }

    pub fn mixes_with_others16(&self) -> bool {
        matches!(self, AudioCategory16::Ambient)
    }

    pub fn silenced_by_switch16(&self) -> bool {
        matches!(
            self,
            AudioCategory16::Ambient | AudioCategory16::SoloAmbient
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum AudioPort16 {
    BuiltInSpeaker,
    BuiltInReceiver,
    Headphones,
    BluetoothA2dp,
    BluetoothHfp,
    UsbAudio,
    Hdmi,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Interruption16 {
    Began,
    EndedShouldResume,
    EndedNoResume,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AudioSession16 {
    pub category: AudioCategory16,
    pub duck_others: bool,
    pub default_to_speaker: bool,
    pub active: bool,
    pub interrupted: bool,
    available_ports: Vec<AudioPort16>,
    current_route: Option<AudioPort16>,
    pub sample_rate: f64,
    pub io_buffer_duration: f64,
}

impl AudioSession16 {
    pub fn new(category: AudioCategory16) -> Self {
        Self {
            category,
            duck_others: false,
            default_to_speaker: false,
            active: false,
            interrupted: false,
            available_ports: vec![AudioPort16::BuiltInSpeaker, AudioPort16::BuiltInReceiver],
            current_route: None,
            sample_rate: 44_100.0,
            io_buffer_duration: 0.005,
        }
    }

    pub fn set_available_ports16(&mut self, ports: Vec<AudioPort16>) {
        self.available_ports = ports;
        if let Some(route) = self.current_route {
            if !self.available_ports.contains(&route) {
                self.current_route = None;
            }
        }
    }

    pub fn preferred_route16(&self) -> Option<AudioPort16> {
        let priority = [
            AudioPort16::Headphones,
            AudioPort16::UsbAudio,
            AudioPort16::Hdmi,
            AudioPort16::BluetoothA2dp,
            AudioPort16::BluetoothHfp,
        ];
        for port in priority {
            if self.available_ports.contains(&port) {
                return Some(port);
            }
        }
        if self.default_to_speaker || self.category != AudioCategory16::PlayAndRecord {
            if self.available_ports.contains(&AudioPort16::BuiltInSpeaker) {
                return Some(AudioPort16::BuiltInSpeaker);
            }
        }
        if self.available_ports.contains(&AudioPort16::BuiltInReceiver) {
            return Some(AudioPort16::BuiltInReceiver);
        }
        self.available_ports.first().copied()
    }

    pub fn activate16(&mut self) -> Round16Result<AudioPort16> {
        if self.interrupted {
            return Err(err_session("cannot activate during an interruption"));
        }
        let route = self
            .preferred_route16()
            .ok_or_else(|| err_session("no output route available"))?;
        self.current_route = Some(route);
        self.active = true;
        Ok(route)
    }

    pub fn deactivate16(&mut self) {
        self.active = false;
        self.current_route = None;
    }

    pub fn handle_interruption16(&mut self, interruption: Interruption16) -> Round16Result<bool> {
        match interruption {
            Interruption16::Began => {
                self.interrupted = true;
                self.active = false;
                Ok(false)
            }
            Interruption16::EndedShouldResume => {
                self.interrupted = false;
                self.activate16()?;
                Ok(true)
            }
            Interruption16::EndedNoResume => {
                self.interrupted = false;
                Ok(false)
            }
        }
    }

    pub fn route_change16(&mut self) -> Round16Result<AudioPort16> {
        if !self.active {
            return Err(err_session("session is not active"));
        }
        let route = self
            .preferred_route16()
            .ok_or_else(|| err_session("no output route available"))?;
        self.current_route = Some(route);
        Ok(route)
    }

    pub fn current_route16(&self) -> Option<AudioPort16> {
        self.current_route
    }

    pub fn set_sample_rate16(&mut self, rate: f64) -> Round16Result<()> {
        if !(8_000.0..=192_000.0).contains(&rate) {
            return Err(err_session("sample rate outside supported range"));
        }
        self.sample_rate = rate;
        Ok(())
    }

    pub fn buffer_frames16(&self) -> u32 {
        (self.sample_rate * self.io_buffer_duration).round() as u32
    }

    pub fn other_audio_volume16(&self) -> f64 {
        if self.active && self.duck_others && !self.category.mixes_with_others16() {
            0.2
        } else if self.active && !self.category.mixes_with_others16() {
            0.0
        } else {
            1.0
        }
    }
}

// ---------------------------------------------------------------------
// Video composition instructions (AVMutableVideoComposition)

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TimeRange16 {
    pub start: f64,
    pub duration: f64,
}

impl TimeRange16 {
    pub fn end16(&self) -> f64 {
        self.start + self.duration
    }

    pub fn contains16(&self, time: f64) -> bool {
        time >= self.start && time < self.end16()
    }

    pub fn validate16(&self) -> Round16Result<()> {
        if self.start < 0.0 {
            return Err(err_composition("time range starts before zero"));
        }
        if self.duration <= 0.0 {
            return Err(err_composition("time range duration must be positive"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Transform16 {
    pub a: f64,
    pub b: f64,
    pub c: f64,
    pub d: f64,
    pub tx: f64,
    pub ty: f64,
}

impl Transform16 {
    pub fn identity16() -> Self {
        Self {
            a: 1.0,
            b: 0.0,
            c: 0.0,
            d: 1.0,
            tx: 0.0,
            ty: 0.0,
        }
    }

    pub fn lerp16(&self, other: Transform16, t: f64) -> Transform16 {
        Transform16 {
            a: self.a + (other.a - self.a) * t,
            b: self.b + (other.b - self.b) * t,
            c: self.c + (other.c - self.c) * t,
            d: self.d + (other.d - self.d) * t,
            tx: self.tx + (other.tx - self.tx) * t,
            ty: self.ty + (other.ty - self.ty) * t,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct LayerInstruction16 {
    pub track_id: u32,
    pub opacity_start: f64,
    pub opacity_end: f64,
    pub transform_start: Transform16,
    pub transform_end: Transform16,
}

impl LayerInstruction16 {
    pub fn opacity_at16(&self, fraction: f64) -> f64 {
        let t = fraction.clamp(0.0, 1.0);
        self.opacity_start + (self.opacity_end - self.opacity_start) * t
    }

    pub fn transform_at16(&self, fraction: f64) -> Transform16 {
        self.transform_start
            .lerp16(self.transform_end, fraction.clamp(0.0, 1.0))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CompositionInstruction16 {
    pub time_range: TimeRange16,
    pub layers: Vec<LayerInstruction16>,
    pub background_red: f64,
    pub background_green: f64,
    pub background_blue: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LayerState16 {
    pub track_id: u32,
    pub opacity: f64,
    pub transform: Transform16,
}

#[derive(Debug, Clone, PartialEq)]
pub struct VideoComposition16 {
    pub render_width: u32,
    pub render_height: u32,
    pub frame_duration: f64,
    pub instructions: Vec<CompositionInstruction16>,
}

impl VideoComposition16 {
    pub fn validate16(&self) -> Round16Result<()> {
        if self.render_width == 0 || self.render_height == 0 {
            return Err(err_composition("render size must be nonzero"));
        }
        if self.frame_duration <= 0.0 {
            return Err(err_composition("frame duration must be positive"));
        }
        if self.instructions.is_empty() {
            return Err(err_composition("composition has no instructions"));
        }
        let mut previous_end = 0.0;
        for instruction in &self.instructions {
            instruction.time_range.validate16()?;
            if instruction.time_range.start < previous_end - 1e-9 {
                return Err(err_composition("instructions overlap or are out of order"));
            }
            previous_end = instruction.time_range.end16();
            for layer in &instruction.layers {
                if !(0.0..=1.0).contains(&layer.opacity_start)
                    || !(0.0..=1.0).contains(&layer.opacity_end)
                {
                    return Err(err_composition("layer opacity outside 0..=1"));
                }
            }
        }
        Ok(())
    }

    pub fn total_duration16(&self) -> f64 {
        self.instructions
            .iter()
            .map(|i| i.time_range.end16())
            .fold(0.0, f64::max)
    }

    pub fn frame_count16(&self) -> u64 {
        (self.total_duration16() / self.frame_duration).ceil() as u64
    }

    pub fn instruction_at16(&self, time: f64) -> Option<&CompositionInstruction16> {
        self.instructions
            .iter()
            .find(|i| i.time_range.contains16(time))
    }

    pub fn layer_states_at16(&self, time: f64) -> Vec<LayerState16> {
        let Some(instruction) = self.instruction_at16(time) else {
            return Vec::new();
        };
        let fraction = (time - instruction.time_range.start) / instruction.time_range.duration;
        instruction
            .layers
            .iter()
            .map(|layer| LayerState16 {
                track_id: layer.track_id,
                opacity: layer.opacity_at16(fraction),
                transform: layer.transform_at16(fraction),
            })
            .collect()
    }

    pub fn visible_tracks_at16(&self, time: f64) -> Vec<u32> {
        self.layer_states_at16(time)
            .into_iter()
            .filter(|state| state.opacity > 0.0)
            .map(|state| state.track_id)
            .collect()
    }
}

// ---------------------------------------------------------------------
// Timed metadata groups (AVTimedMetadataGroup)

#[derive(Debug, Clone, PartialEq)]
pub struct MetadataItem16 {
    pub identifier: String,
    pub value: String,
    pub time_range: TimeRange16,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TimedMetadataGroup16 {
    pub items: Vec<MetadataItem16>,
    pub time_range: TimeRange16,
}

impl TimedMetadataGroup16 {
    pub fn new(items: Vec<MetadataItem16>) -> Round16Result<Self> {
        if items.is_empty() {
            return Err(err_metadata("metadata group has no items"));
        }
        let start = items
            .iter()
            .map(|i| i.time_range.start)
            .fold(f64::INFINITY, f64::min);
        let end = items
            .iter()
            .map(|i| i.time_range.end16())
            .fold(f64::NEG_INFINITY, f64::max);
        Ok(Self {
            items,
            time_range: TimeRange16 {
                start,
                duration: end - start,
            },
        })
    }

    pub fn item_for_identifier16(&self, identifier: &str) -> Option<&MetadataItem16> {
        self.items.iter().find(|i| i.identifier == identifier)
    }
}

#[derive(Debug, Clone, Default)]
pub struct MetadataOutput16 {
    identifiers: Vec<String>,
    groups: Vec<TimedMetadataGroup16>,
}

impl MetadataOutput16 {
    pub fn new(identifiers: Vec<String>) -> Self {
        Self {
            identifiers,
            groups: Vec::new(),
        }
    }

    pub fn set_identifiers16(&mut self, identifiers: Vec<String>) {
        self.identifiers = identifiers;
    }

    pub fn accept16(&mut self, group: TimedMetadataGroup16) -> Round16Result<usize> {
        let accepted: Vec<MetadataItem16> = group
            .items
            .iter()
            .filter(|item| {
                self.identifiers.is_empty() || self.identifiers.contains(&item.identifier)
            })
            .cloned()
            .collect();
        if accepted.is_empty() {
            return Ok(0);
        }
        let count = accepted.len();
        self.groups.push(TimedMetadataGroup16::new(accepted)?);
        self.groups
            .sort_by(|a, b| a.time_range.start.total_cmp(&b.time_range.start));
        Ok(count)
    }

    pub fn groups_at16(&self, time: f64) -> Vec<&TimedMetadataGroup16> {
        self.groups
            .iter()
            .filter(|g| g.time_range.contains16(time))
            .collect()
    }

    pub fn values_at16(&self, time: f64, identifier: &str) -> Vec<String> {
        self.groups_at16(time)
            .iter()
            .filter_map(|g| g.item_for_identifier16(identifier))
            .map(|item| item.value.clone())
            .collect()
    }

    pub fn group_count16(&self) -> usize {
        self.groups.len()
    }

    pub fn merge_overlapping16(&mut self) {
        let mut merged: Vec<TimedMetadataGroup16> = Vec::new();
        for group in std::mem::take(&mut self.groups) {
            let overlaps_last = merged
                .last()
                .is_some_and(|last| group.time_range.start <= last.time_range.end16());
            if overlaps_last {
                let last = merged.last_mut().unwrap();
                let mut items = last.items.clone();
                items.extend(group.items.iter().cloned());
                if let Ok(combined) = TimedMetadataGroup16::new(items) {
                    *last = combined;
                    continue;
                }
            }
            merged.push(group);
        }
        self.groups = merged;
    }
}

// ---------------------------------------------------------------------
// Depth data conversion (AVDepthData)

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DepthAccuracy16 {
    Relative,
    Absolute,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DepthQuality16 {
    Low,
    High,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DepthData16 {
    pub width: u32,
    pub height: u32,
    pub disparity: Vec<f32>,
    pub accuracy: DepthAccuracy16,
    pub quality: DepthQuality16,
    pub filtered: bool,
    pub focal_length_px: f64,
    pub baseline_m: f64,
}

impl DepthData16 {
    pub fn validate16(&self) -> Round16Result<()> {
        if self.width == 0 || self.height == 0 {
            return Err(err_depth("depth map dimensions must be nonzero"));
        }
        if self.disparity.len() != (self.width * self.height) as usize {
            return Err(err_depth("disparity buffer size does not match dimensions"));
        }
        if self.focal_length_px <= 0.0 || self.baseline_m <= 0.0 {
            return Err(err_depth("calibration values must be positive"));
        }
        Ok(())
    }

    pub fn depth_at16(&self, index: usize) -> Round16Result<f64> {
        self.validate16()?;
        let disparity = *self
            .disparity
            .get(index)
            .ok_or_else(|| err_depth("depth index out of range"))?;
        if disparity <= 0.0 {
            return Err(err_depth("disparity must be positive to convert"));
        }
        Ok(self.focal_length_px * self.baseline_m / disparity as f64)
    }

    pub fn depth_map16(&self) -> Round16Result<Vec<f64>> {
        self.validate16()?;
        let mut out = Vec::with_capacity(self.disparity.len());
        for (index, disparity) in self.disparity.iter().enumerate() {
            if *disparity <= 0.0 {
                out.push(f64::INFINITY);
            } else {
                out.push(self.depth_at16(index)?);
            }
        }
        Ok(out)
    }

    pub fn disparity_from_depth16(&self, depth_m: f64) -> Round16Result<f64> {
        if depth_m <= 0.0 {
            return Err(err_depth("depth must be positive"));
        }
        Ok(self.focal_length_px * self.baseline_m / depth_m)
    }

    pub fn scaled_calibration16(&self, scale: f64) -> Round16Result<(f64, f64)> {
        if scale <= 0.0 {
            return Err(err_depth("scale must be positive"));
        }
        Ok((self.focal_length_px * scale, self.baseline_m))
    }

    pub fn valid_fraction16(&self) -> f64 {
        if self.disparity.is_empty() {
            return 0.0;
        }
        let valid = self.disparity.iter().filter(|d| **d > 0.0).count();
        valid as f64 / self.disparity.len() as f64
    }

    pub fn median_depth16(&self) -> Round16Result<f64> {
        let map = self.depth_map16()?;
        let mut finite: Vec<f64> = map.into_iter().filter(|d| d.is_finite()).collect();
        if finite.is_empty() {
            return Err(err_depth("no valid depth samples"));
        }
        finite.sort_by(|a, b| a.total_cmp(b));
        let mid = finite.len() / 2;
        if finite.len() % 2 == 1 {
            Ok(finite[mid])
        } else {
            Ok((finite[mid - 1] + finite[mid]) / 2.0)
        }
    }

    pub fn converting_to_accuracy16(&self, accuracy: DepthAccuracy16) -> DepthData16 {
        let mut converted = self.clone();
        converted.accuracy = accuracy;
        converted
    }
}

pub fn depth_histogram16(data: &DepthData16, bins: usize) -> Round16Result<BTreeMap<usize, u32>> {
    if bins == 0 {
        return Err(err_depth("histogram needs at least one bin"));
    }
    let map = data.depth_map16()?;
    let finite: Vec<f64> = map.into_iter().filter(|d| d.is_finite()).collect();
    if finite.is_empty() {
        return Err(err_depth("no valid depth samples"));
    }
    let min = finite.iter().copied().fold(f64::INFINITY, f64::min);
    let max = finite.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let span = (max - min).max(1e-9);
    let mut histogram = BTreeMap::new();
    for depth in finite {
        let bin = (((depth - min) / span) * bins as f64) as usize;
        *histogram.entry(bin.min(bins - 1)).or_insert(0) += 1;
    }
    Ok(histogram)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_route_priority() {
        let mut session = AudioSession16::new(AudioCategory16::Playback);
        assert_eq!(session.activate16().unwrap(), AudioPort16::BuiltInSpeaker);
        session.set_available_ports16(vec![
            AudioPort16::BuiltInSpeaker,
            AudioPort16::Headphones,
            AudioPort16::BluetoothA2dp,
        ]);
        assert_eq!(session.route_change16().unwrap(), AudioPort16::Headphones);
        session.set_available_ports16(vec![AudioPort16::BuiltInSpeaker]);
        assert_eq!(session.route_change16().unwrap(), AudioPort16::BuiltInSpeaker);
    }

    #[test]
    fn session_play_and_record_defaults_to_receiver() {
        let mut session = AudioSession16::new(AudioCategory16::PlayAndRecord);
        assert_eq!(session.activate16().unwrap(), AudioPort16::BuiltInReceiver);
        session.default_to_speaker = true;
        assert_eq!(session.route_change16().unwrap(), AudioPort16::BuiltInSpeaker);
        assert!(session.category.allows_recording16());
        assert!(!AudioCategory16::Playback.allows_recording16());
        assert!(AudioCategory16::Ambient.silenced_by_switch16());
    }

    #[test]
    fn session_interruption_flow() {
        let mut session = AudioSession16::new(AudioCategory16::Playback);
        session.activate16().unwrap();
        assert!(!session.handle_interruption16(Interruption16::Began).unwrap());
        assert!(!session.active);
        assert!(session.activate16().is_err());
        assert!(session
            .handle_interruption16(Interruption16::EndedShouldResume)
            .unwrap());
        assert!(session.active);
        session.handle_interruption16(Interruption16::Began).unwrap();
        assert!(!session
            .handle_interruption16(Interruption16::EndedNoResume)
            .unwrap());
        assert!(!session.active);
    }

    #[test]
    fn session_ducking_and_buffers() {
        let mut session = AudioSession16::new(AudioCategory16::Playback);
        session.duck_others = true;
        assert_eq!(session.other_audio_volume16(), 1.0);
        session.activate16().unwrap();
        assert_eq!(session.other_audio_volume16(), 0.2);
        assert_eq!(session.buffer_frames16(), 221);
        assert!(session.set_sample_rate16(100.0).is_err());
        session.set_sample_rate16(48_000.0).unwrap();
        assert_eq!(session.buffer_frames16(), 240);
    }

    fn composition() -> VideoComposition16 {
        VideoComposition16 {
            render_width: 1920,
            render_height: 1080,
            frame_duration: 1.0 / 30.0,
            instructions: vec![
                CompositionInstruction16 {
                    time_range: TimeRange16 {
                        start: 0.0,
                        duration: 2.0,
                    },
                    layers: vec![LayerInstruction16 {
                        track_id: 1,
                        opacity_start: 0.0,
                        opacity_end: 1.0,
                        transform_start: Transform16::identity16(),
                        transform_end: Transform16 {
                            tx: 100.0,
                            ..Transform16::identity16()
                        },
                    }],
                    background_red: 0.0,
                    background_green: 0.0,
                    background_blue: 0.0,
                },
                CompositionInstruction16 {
                    time_range: TimeRange16 {
                        start: 2.0,
                        duration: 3.0,
                    },
                    layers: vec![LayerInstruction16 {
                        track_id: 2,
                        opacity_start: 1.0,
                        opacity_end: 1.0,
                        transform_start: Transform16::identity16(),
                        transform_end: Transform16::identity16(),
                    }],
                    background_red: 1.0,
                    background_green: 1.0,
                    background_blue: 1.0,
                },
            ],
        }
    }

    #[test]
    fn composition_ramps_and_frames() {
        let comp = composition();
        comp.validate16().unwrap();
        assert_eq!(comp.total_duration16(), 5.0);
        assert_eq!(comp.frame_count16(), 150);
        let states = comp.layer_states_at16(1.0);
        assert_eq!(states.len(), 1);
        assert!((states[0].opacity - 0.5).abs() < 1e-9);
        assert!((states[0].transform.tx - 50.0).abs() < 1e-9);
        assert_eq!(comp.visible_tracks_at16(3.0), [2]);
        assert!(comp.layer_states_at16(9.0).is_empty());
    }

    #[test]
    fn composition_validation_refusals() {
        let mut comp = composition();
        comp.instructions[1].time_range.start = 1.0;
        assert!(comp.validate16().is_err());
        let mut comp = composition();
        comp.instructions[0].layers[0].opacity_end = 2.0;
        assert!(comp.validate16().is_err());
        let mut comp = composition();
        comp.frame_duration = 0.0;
        assert!(comp.validate16().is_err());
    }

    fn item(id: &str, value: &str, start: f64, duration: f64) -> MetadataItem16 {
        MetadataItem16 {
            identifier: id.into(),
            value: value.into(),
            time_range: TimeRange16 { start, duration },
        }
    }

    #[test]
    fn metadata_grouping_and_filtering() {
        let mut output = MetadataOutput16::new(vec!["title".into()]);
        let group = TimedMetadataGroup16::new(vec![
            item("title", "Intro", 0.0, 2.0),
            item("location", "Studio", 0.0, 2.0),
        ])
        .unwrap();
        assert_eq!(output.accept16(group).unwrap(), 1);
        assert_eq!(output.values_at16(1.0, "title"), ["Intro"]);
        assert!(output.values_at16(5.0, "title").is_empty());
        assert_eq!(output.group_count16(), 1);
    }

    #[test]
    fn metadata_merge_overlapping() {
        let mut output = MetadataOutput16::new(vec![]);
        output
            .accept16(TimedMetadataGroup16::new(vec![item("a", "1", 0.0, 2.0)]).unwrap())
            .unwrap();
        output
            .accept16(TimedMetadataGroup16::new(vec![item("b", "2", 1.0, 2.0)]).unwrap())
            .unwrap();
        output
            .accept16(TimedMetadataGroup16::new(vec![item("c", "3", 5.0, 1.0)]).unwrap())
            .unwrap();
        assert_eq!(output.group_count16(), 3);
        output.merge_overlapping16();
        assert_eq!(output.group_count16(), 2);
        assert_eq!(output.values_at16(1.5, "b"), ["2"]);
        assert!(TimedMetadataGroup16::new(vec![]).is_err());
    }

    fn depth_data() -> DepthData16 {
        DepthData16 {
            width: 2,
            height: 2,
            disparity: vec![10.0, 20.0, 0.0, 40.0],
            accuracy: DepthAccuracy16::Absolute,
            quality: DepthQuality16::High,
            filtered: true,
            focal_length_px: 1000.0,
            baseline_m: 0.05,
        }
    }

    #[test]
    fn depth_conversion_math() {
        let data = depth_data();
        assert_eq!(data.depth_at16(0).unwrap(), 5.0);
        assert_eq!(data.depth_at16(1).unwrap(), 2.5);
        assert!(data.depth_at16(2).is_err());
        assert_eq!(data.disparity_from_depth16(5.0).unwrap(), 10.0);
        assert_eq!(data.valid_fraction16(), 0.75);
        assert_eq!(data.median_depth16().unwrap(), 2.5);
        let map = data.depth_map16().unwrap();
        assert!(map[2].is_infinite());
    }

    #[test]
    fn depth_histogram_and_scaling() {
        let data = depth_data();
        let histogram = depth_histogram16(&data, 2).unwrap();
        assert_eq!(histogram.values().sum::<u32>(), 3);
        assert_eq!(data.scaled_calibration16(2.0).unwrap(), (2000.0, 0.05));
        assert!(data.scaled_calibration16(0.0).is_err());
        let relative = data.converting_to_accuracy16(DepthAccuracy16::Relative);
        assert_eq!(relative.accuracy, DepthAccuracy16::Relative);
        assert!(depth_histogram16(&data, 0).is_err());
    }

    #[test]
    fn depth_validation_refusals() {
        let mut data = depth_data();
        data.disparity.pop();
        assert!(data.validate16().is_err());
        let mut data = depth_data();
        data.focal_length_px = 0.0;
        assert!(data.validate16().is_err());
    }
}
