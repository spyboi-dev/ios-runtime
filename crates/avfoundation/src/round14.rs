//! Round 14: buffer-aware adaptive bitrate switching, audio
//! session categories, frame-rate conversion, and timed metadata
//! groups.

use std::collections::{BTreeMap, HashSet};
use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum Round14Error {
    Abr(String),
    Session(String),
    FrameRate(String),
    Metadata(String),
}

impl fmt::Display for Round14Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Round14Error::Abr(m) => write!(f, "abr: {m}"),
            Round14Error::Session(m) => write!(f, "audio session: {m}"),
            Round14Error::FrameRate(m) => write!(f, "frame rate: {m}"),
            Round14Error::Metadata(m) => write!(f, "metadata: {m}"),
        }
    }
}

impl std::error::Error for Round14Error {}

pub type Round14Result<T> = Result<T, Round14Error>;

fn err_abr(msg: &str) -> Round14Error {
    Round14Error::Abr(msg.to_string())
}
fn err_session(msg: &str) -> Round14Error {
    Round14Error::Session(msg.to_string())
}
fn err_frame(msg: &str) -> Round14Error {
    Round14Error::FrameRate(msg.to_string())
}
fn err_meta(msg: &str) -> Round14Error {
    Round14Error::Metadata(msg.to_string())
}

fn finite(v: f64) -> bool {
    v.is_finite()
}

// ---------------------------------------------------------------------
// Buffer-aware adaptive bitrate switching

#[derive(Debug, Clone, PartialEq)]
pub struct Variant14 {
    pub id: String,
    pub bitrate: u64,
    pub width: u32,
    pub height: u32,
    pub codec: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AbrReason14 {
    Startup,
    PanicDownshift,
    ThroughputDownshift,
    UpSwitch,
    Hold,
    Cooldown,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AbrDecision14 {
    pub variant_index: usize,
    pub variant_id: String,
    pub switched: bool,
    pub reason: AbrReason14,
    pub estimate_bps: f64,
    pub buffer_seconds: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AbrController14 {
    variants: Vec<Variant14>,
    current: usize,
    estimate_bps: f64,
    segment_duration: f64,
    max_bitrate: Option<u64>,
    max_height: Option<u32>,
    cooldown: u32,
    up_streak: u32,
    decisions: u64,
    switches: u64,
    up_switches: u64,
    down_switches: u64,
}

impl AbrController14 {
    pub fn new(
        mut variants: Vec<Variant14>,
        segment_duration: f64,
        max_bitrate: Option<u64>,
        max_height: Option<u32>,
    ) -> Round14Result<Self> {
        if variants.is_empty() {
            return Err(err_abr("ABR controller needs at least one variant"));
        }
        if !finite(segment_duration) || segment_duration <= 0.0 {
            return Err(err_abr("segment duration must be positive and finite"));
        }
        let mut ids = HashSet::new();
        for variant in &variants {
            if variant.id.trim().is_empty() || !ids.insert(variant.id.clone()) {
                return Err(err_abr("variant ids must be unique and non-empty"));
            }
            if variant.bitrate == 0 || variant.width == 0 || variant.height == 0 {
                return Err(err_abr("variant bitrate and dimensions must be positive"));
            }
        }
        variants.sort_by_key(|v| (v.bitrate, v.height, v.id.clone()));
        Ok(AbrController14 {
            variants,
            current: 0,
            estimate_bps: 0.0,
            segment_duration,
            max_bitrate,
            max_height,
            cooldown: 0,
            up_streak: 0,
            decisions: 0,
            switches: 0,
            up_switches: 0,
            down_switches: 0,
        })
    }

    pub fn observe_download14(&mut self, bytes: u64, seconds: f64) -> Round14Result<f64> {
        if bytes == 0 || !finite(seconds) || seconds <= 0.0 {
            return Err(err_abr("download observation needs bytes and positive time"));
        }
        let sample = bytes as f64 * 8.0 / seconds;
        self.estimate_bps = if self.estimate_bps == 0.0 {
            sample
        } else {
            self.estimate_bps * 0.7 + sample * 0.3
        };
        Ok(self.estimate_bps)
    }

    fn eligible(&self, index: usize, headroom: f64) -> bool {
        let variant = &self.variants[index];
        if self.max_bitrate.is_some_and(|cap| variant.bitrate > cap) {
            return false;
        }
        if self.max_height.is_some_and(|cap| variant.height > cap) {
            return false;
        }
        self.estimate_bps == 0.0 || (variant.bitrate as f64) <= self.estimate_bps * headroom
    }

    fn highest_eligible(&self, headroom: f64) -> usize {
        (0..self.variants.len())
            .rev()
            .find(|i| self.eligible(*i, headroom))
            .unwrap_or(0)
    }

    fn switch_to(&mut self, target: usize, reason: AbrReason14, buffer_seconds: f64) -> AbrDecision14 {
        let switched = target != self.current;
        if switched {
            if target > self.current {
                self.up_switches += 1;
            } else {
                self.down_switches += 1;
            }
            self.switches += 1;
            self.current = target;
        }
        AbrDecision14 {
            variant_index: self.current,
            variant_id: self.variants[self.current].id.clone(),
            switched,
            reason,
            estimate_bps: self.estimate_bps,
            buffer_seconds,
        }
    }

    /// Decide the next segment's variant. A buffer below three
    /// quarters of a segment panics down at once; throughput
    /// downshifts are immediate; up-switches move one rung after
    /// two qualifying decisions and respect the cooldown.
    pub fn decide14(&mut self, buffer_seconds: f64) -> Round14Result<AbrDecision14> {
        if !finite(buffer_seconds) || buffer_seconds < 0.0 {
            return Err(err_abr("buffer level must be finite and non-negative"));
        }
        self.decisions += 1;
        if self.decisions == 1 && self.estimate_bps == 0.0 {
            return Ok(self.switch_to(0, AbrReason14::Startup, buffer_seconds));
        }
        if buffer_seconds < self.segment_duration * 0.75 && self.current > 0 {
            let target = self.highest_eligible(0.5).min(self.current - 1);
            self.cooldown = 2;
            self.up_streak = 0;
            return Ok(self.switch_to(target, AbrReason14::PanicDownshift, buffer_seconds));
        }
        let target = self.highest_eligible(0.85);
        if target < self.current {
            self.cooldown = 1;
            self.up_streak = 0;
            return Ok(self.switch_to(target, AbrReason14::ThroughputDownshift, buffer_seconds));
        }
        if target > self.current {
            if self.cooldown > 0 {
                self.cooldown -= 1;
                self.up_streak = 0;
                return Ok(self.switch_to(self.current, AbrReason14::Cooldown, buffer_seconds));
            }
            self.up_streak += 1;
            if self.up_streak >= 2 {
                self.up_streak = 0;
                self.cooldown = 1;
                let next = self.current + 1;
                return Ok(self.switch_to(next, AbrReason14::UpSwitch, buffer_seconds));
            }
            return Ok(self.switch_to(self.current, AbrReason14::Hold, buffer_seconds));
        }
        self.up_streak = 0;
        if self.cooldown > 0 {
            self.cooldown -= 1;
        }
        Ok(self.switch_to(self.current, AbrReason14::Hold, buffer_seconds))
    }

    pub fn current_variant14(&self) -> &Variant14 {
        &self.variants[self.current]
    }

    pub fn estimate_bps14(&self) -> f64 {
        self.estimate_bps
    }

    pub fn stats14(&self) -> (u64, u64, u64, u64) {
        (self.decisions, self.switches, self.up_switches, self.down_switches)
    }
}

// ---------------------------------------------------------------------
// Audio session categories, modes, and options

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioCategory14 {
    Ambient,
    SoloAmbient,
    Playback,
    Record,
    PlayAndRecord,
    MultiRoute,
}

impl AudioCategory14 {
    pub fn supports_input(&self) -> bool {
        matches!(
            self,
            AudioCategory14::Record | AudioCategory14::PlayAndRecord | AudioCategory14::MultiRoute
        )
    }

    pub fn supports_output(&self) -> bool {
        !matches!(self, AudioCategory14::Record)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioMode14 {
    Default,
    SpokenAudio,
    VideoChat,
    VoiceChat,
    GameChat,
    VideoRecording,
    Measurement,
    MoviePlayback,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AudioOptions14 {
    pub mix_with_others: bool,
    pub duck_others: bool,
    pub allow_bluetooth: bool,
    pub allow_airplay: bool,
    pub default_to_speaker: bool,
    pub interrupt_spoken_audio: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OtherAudio14 {
    Pause,
    Duck,
    Continue,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioRoute14 {
    Receiver,
    Speaker,
    Headphones,
    Bluetooth,
    AirPlay,
    Usb,
}

pub fn validate_audio_session14(
    category: AudioCategory14,
    mode: AudioMode14,
    options: AudioOptions14,
    wants_input: bool,
    wants_output: bool,
) -> Vec<String> {
    let mut issues = Vec::new();
    if wants_input && !category.supports_input() {
        issues.push("category does not support input".to_string());
    }
    if wants_output && !category.supports_output() {
        issues.push("category does not support output".to_string());
    }
    if options.duck_others && !options.mix_with_others {
        issues.push("duckOthers requires mixWithOthers".to_string());
    }
    if options.default_to_speaker && category != AudioCategory14::PlayAndRecord {
        issues.push("defaultToSpeaker requires PlayAndRecord".to_string());
    }
    if options.interrupt_spoken_audio
        && !matches!(category, AudioCategory14::Playback | AudioCategory14::PlayAndRecord)
    {
        issues.push("interruptSpokenAudio requires Playback or PlayAndRecord".to_string());
    }
    if options.allow_airplay && !category.supports_output() {
        issues.push("allowAirPlay requires an output category".to_string());
    }
    match mode {
        AudioMode14::Measurement
            if !matches!(category, AudioCategory14::Record | AudioCategory14::PlayAndRecord) =>
        {
            issues.push("measurement mode requires Record or PlayAndRecord".to_string())
        }
        AudioMode14::VideoChat | AudioMode14::VoiceChat | AudioMode14::GameChat
            if category != AudioCategory14::PlayAndRecord =>
        {
            issues.push("chat modes require PlayAndRecord".to_string())
        }
        AudioMode14::VideoRecording if !category.supports_input() => {
            issues.push("video recording mode requires input".to_string())
        }
        AudioMode14::MoviePlayback if category != AudioCategory14::Playback => {
            issues.push("movie playback mode requires Playback".to_string())
        }
        _ => {}
    }
    issues
}

#[derive(Debug, Clone, PartialEq)]
pub struct AudioSession14 {
    pub category: AudioCategory14,
    pub mode: AudioMode14,
    pub options: AudioOptions14,
    pub active: bool,
    pub interrupted: bool,
    pub route: AudioRoute14,
}

impl AudioSession14 {
    pub fn new(
        category: AudioCategory14,
        mode: AudioMode14,
        options: AudioOptions14,
        wants_input: bool,
        wants_output: bool,
    ) -> Round14Result<Self> {
        let issues = validate_audio_session14(category, mode, options, wants_input, wants_output);
        if !issues.is_empty() {
            return Err(err_session(&issues.join("; ")));
        }
        Ok(AudioSession14 {
            category,
            mode,
            options,
            active: false,
            interrupted: false,
            route: AudioRoute14::Speaker,
        })
    }

    pub fn set_category14(
        &mut self,
        category: AudioCategory14,
        mode: AudioMode14,
        options: AudioOptions14,
        wants_input: bool,
        wants_output: bool,
    ) -> Round14Result<()> {
        let issues = validate_audio_session14(category, mode, options, wants_input, wants_output);
        if !issues.is_empty() {
            return Err(err_session(&issues.join("; ")));
        }
        self.category = category;
        self.mode = mode;
        self.options = options;
        Ok(())
    }

    pub fn other_audio_action14(&self) -> OtherAudio14 {
        match self.category {
            AudioCategory14::Ambient => OtherAudio14::Continue,
            AudioCategory14::SoloAmbient => OtherAudio14::Pause,
            _ if self.options.duck_others => OtherAudio14::Duck,
            _ if self.options.mix_with_others => OtherAudio14::Continue,
            _ => OtherAudio14::Pause,
        }
    }

    pub fn activate14(&mut self) -> OtherAudio14 {
        self.active = true;
        self.interrupted = false;
        self.other_audio_action14()
    }

    pub fn deactivate14(&mut self, notify_others: bool) -> bool {
        let was_active = self.active;
        self.active = false;
        was_active && notify_others
    }

    pub fn begin_interruption14(&mut self) -> bool {
        if !self.active {
            return false;
        }
        self.interrupted = true;
        true
    }

    pub fn end_interruption14(&mut self, should_resume: bool) -> bool {
        let was_interrupted = self.interrupted;
        self.interrupted = false;
        was_interrupted && should_resume && self.active
    }

    pub fn available_routes14(&self, bluetooth_connected: bool, airplay_connected: bool) -> Vec<AudioRoute14> {
        let mut routes = Vec::new();
        if self.category.supports_output() {
            if self.category == AudioCategory14::PlayAndRecord && !self.options.default_to_speaker {
                routes.push(AudioRoute14::Receiver);
            }
            routes.push(AudioRoute14::Speaker);
            routes.push(AudioRoute14::Headphones);
            if self.options.allow_bluetooth && bluetooth_connected {
                routes.push(AudioRoute14::Bluetooth);
            }
            if self.options.allow_airplay && airplay_connected {
                routes.push(AudioRoute14::AirPlay);
            }
            routes.push(AudioRoute14::Usb);
        }
        routes
    }

    pub fn input_available14(&self, microphone_granted: bool) -> bool {
        self.category.supports_input() && microphone_granted && !self.interrupted
    }
}

// ---------------------------------------------------------------------
// Frame-rate conversion

fn gcd(mut a: u32, mut b: u32) -> u32 {
    while b != 0 {
        let r = a % b;
        a = b;
        b = r;
    }
    a
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameRate14 {
    pub numerator: u32,
    pub denominator: u32,
}

impl FrameRate14 {
    pub fn new(numerator: u32, denominator: u32) -> Round14Result<Self> {
        if numerator == 0 || denominator == 0 {
            return Err(err_frame("frame rate terms must be positive"));
        }
        let divisor = gcd(numerator, denominator);
        Ok(FrameRate14 {
            numerator: numerator / divisor,
            denominator: denominator / divisor,
        })
    }

    pub fn fps(&self) -> f64 {
        self.numerator as f64 / self.denominator as f64
    }

    pub fn period(&self) -> f64 {
        self.denominator as f64 / self.numerator as f64
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct FrameConversion14 {
    pub indices: Vec<usize>,
    pub duplicates: usize,
    pub drops: usize,
}

/// Nearest-frame conversion from a constant source rate to a
/// constant target rate. Target frame i samples the source at its
/// midpoint time, so 24-to-30 conversion duplicates every fourth
/// source frame in a stable cadence.
pub fn convert_frame_indices14(
    source: FrameRate14,
    target: FrameRate14,
    source_frames: usize,
) -> Round14Result<FrameConversion14> {
    if source_frames == 0 {
        return Err(err_frame("source has no frames"));
    }
    let target_frames = ((source_frames as u128 * target.numerator as u128 * source.denominator as u128
        + (source.numerator as u128 * target.denominator as u128) / 2)
        / (source.numerator as u128 * target.denominator as u128)) as usize;
    let target_frames = target_frames.max(1);
    let mut indices = Vec::with_capacity(target_frames);
    for i in 0..target_frames {
        let numerator = (2 * i as u128 + 1) * source.numerator as u128 * target.denominator as u128;
        let denominator = 2 * source.denominator as u128 * target.numerator as u128;
        let index = (numerator / denominator) as usize;
        indices.push(index.min(source_frames - 1));
    }
    let duplicates = indices.windows(2).filter(|w| w[0] == w[1]).count();
    let unique: HashSet<usize> = indices.iter().copied().collect();
    Ok(FrameConversion14 {
        indices,
        duplicates,
        drops: source_frames - unique.len(),
    })
}

/// Source frames and blend weight for motion-interpolated output
/// at a target frame index.
pub fn blend_weights14(
    source: FrameRate14,
    target: FrameRate14,
    target_index: usize,
    source_frames: usize,
) -> Round14Result<(usize, usize, f64)> {
    if source_frames == 0 {
        return Err(err_frame("source has no frames"));
    }
    let position = (target_index as f64 + 0.5) * source.fps() / target.fps() - 0.5;
    let lower = position.floor();
    let weight = position - lower;
    let lower_index = lower.clamp(0.0, (source_frames - 1) as f64) as usize;
    let upper_index = (lower_index + 1).min(source_frames - 1);
    let weight = if lower < 0.0 || lower_index + 1 >= source_frames {
        0.0
    } else {
        weight
    };
    Ok((lower_index, upper_index, weight))
}

/// Sample-and-hold conversion of variable-frame-rate timestamps to
/// a constant-rate timeline. Each output tick holds the latest
/// source frame at or before it; ticks before the first frame are
/// None.
pub fn vfr_to_cfr14(
    timestamps: &[f64],
    target: FrameRate14,
    duration: f64,
) -> Round14Result<Vec<Option<usize>>> {
    if timestamps.is_empty() {
        return Err(err_frame("VFR conversion needs timestamps"));
    }
    if timestamps.iter().any(|t| !finite(*t) || *t < 0.0) {
        return Err(err_frame("timestamps must be finite and non-negative"));
    }
    if timestamps.windows(2).any(|w| w[1] < w[0]) {
        return Err(err_frame("timestamps must be non-decreasing"));
    }
    if !finite(duration) || duration <= 0.0 {
        return Err(err_frame("duration must be positive and finite"));
    }
    let frames = (duration * target.fps()).ceil() as usize;
    let mut out = Vec::with_capacity(frames);
    let mut current: Option<usize> = None;
    let mut next = 0usize;
    for frame in 0..frames {
        let time = frame as f64 / target.fps();
        while next < timestamps.len() && timestamps[next] <= time + 1e-9 {
            current = Some(next);
            next += 1;
        }
        out.push(current);
    }
    Ok(out)
}

// ---------------------------------------------------------------------
// Timed metadata groups

#[derive(Debug, Clone, PartialEq)]
pub struct TimedGroup14 {
    pub id: String,
    pub start: f64,
    pub duration: f64,
    pub locale: String,
    pub title: String,
    pub items: BTreeMap<String, String>,
}

impl TimedGroup14 {
    pub fn end(&self) -> f64 {
        self.start + self.duration
    }

    fn contains(&self, time: f64) -> bool {
        time >= self.start && time < self.end()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TimedMetadata14 {
    groups: Vec<TimedGroup14>,
}

fn primary_subtag(locale: &str) -> &str {
    locale.split(['-', '_']).next().unwrap_or(locale)
}

impl TimedMetadata14 {
    pub fn new(mut groups: Vec<TimedGroup14>) -> Round14Result<Self> {
        let mut ids = HashSet::new();
        for group in &groups {
            if group.id.trim().is_empty() || !ids.insert(group.id.clone()) {
                return Err(err_meta("metadata group ids must be unique and non-empty"));
            }
            if !finite(group.start) || group.start < 0.0 || !finite(group.duration) || group.duration <= 0.0 {
                return Err(err_meta("metadata group timing is invalid"));
            }
        }
        groups.sort_by(|a, b| {
            a.start
                .partial_cmp(&b.start)
                .unwrap()
                .then(a.end().partial_cmp(&b.end()).unwrap())
                .then(a.id.cmp(&b.id))
        });
        Ok(TimedMetadata14 { groups })
    }

    pub fn groups14(&self) -> &[TimedGroup14] {
        &self.groups
    }

    pub fn active14(&self, time: f64) -> Vec<&TimedGroup14> {
        self.groups.iter().filter(|g| g.contains(time)).collect()
    }

    /// Pick the active group for a locale preference list: exact
    /// locale first, then primary language subtag, then an
    /// untagged group, then the earliest active group.
    pub fn select14(&self, time: f64, preferences: &[&str]) -> Option<&TimedGroup14> {
        let active = self.active14(time);
        if active.is_empty() {
            return None;
        }
        for preference in preferences {
            if let Some(group) = active.iter().find(|g| g.locale.eq_ignore_ascii_case(preference)) {
                return Some(group);
            }
        }
        for preference in preferences {
            if let Some(group) = active
                .iter()
                .find(|g| primary_subtag(&g.locale).eq_ignore_ascii_case(primary_subtag(preference)))
            {
                return Some(group);
            }
        }
        if let Some(group) = active.iter().find(|g| g.locale.is_empty()) {
            return Some(group);
        }
        active.first().copied()
    }

    pub fn item14(&self, time: f64, preferences: &[&str], key: &str) -> Option<&str> {
        self.select14(time, preferences)
            .and_then(|group| group.items.get(key))
            .map(|value| value.as_str())
    }

    pub fn next_change14(&self, time: f64) -> Option<f64> {
        self.groups
            .iter()
            .flat_map(|g| [g.start, g.end()])
            .filter(|boundary| *boundary > time + 1e-9)
            .min_by(|a, b| a.partial_cmp(b).unwrap())
    }

    /// Merge adjacent groups with the same locale, title, and
    /// items when the gap between them is within `max_gap`.
    pub fn merge_adjacent14(&self, max_gap: f64) -> Round14Result<TimedMetadata14> {
        if !finite(max_gap) || max_gap < 0.0 {
            return Err(err_meta("merge gap must be finite and non-negative"));
        }
        let mut merged: Vec<TimedGroup14> = Vec::new();
        for group in &self.groups {
            let can_merge = merged.last().is_some_and(|last: &TimedGroup14| {
                group.start >= last.end() - 1e-9
                    && group.start - last.end() <= max_gap + 1e-9
                    && group.locale == last.locale
                    && group.title == last.title
                    && group.items == last.items
            });
            if can_merge {
                let last = merged.last_mut().unwrap();
                last.duration = group.end() - last.start;
            } else {
                merged.push(group.clone());
            }
        }
        TimedMetadata14::new(merged)
    }

    pub fn chapters14(&self) -> Vec<(f64, f64, String)> {
        let mut chapters: Vec<&TimedGroup14> = self
            .groups
            .iter()
            .filter(|g| !g.title.is_empty())
            .collect();
        chapters.sort_by(|a, b| a.start.partial_cmp(&b.start).unwrap().then(a.id.cmp(&b.id)));
        chapters
            .iter()
            .enumerate()
            .map(|(i, group)| {
                let end = chapters
                    .get(i + 1)
                    .map(|next| next.start)
                    .unwrap_or_else(|| group.end());
                (group.start, end.max(group.end()), group.title.clone())
            })
            .collect()
    }
}

// ---------------------------------------------------------------------
// Tests

#[cfg(test)]
mod tests {
    use super::*;

    fn variants() -> Vec<Variant14> {
        vec![
            Variant14 { id: "low".into(), bitrate: 400_000, width: 640, height: 360, codec: "avc".into() },
            Variant14 { id: "mid".into(), bitrate: 1_200_000, width: 1280, height: 720, codec: "avc".into() },
            Variant14 { id: "high".into(), bitrate: 4_000_000, width: 1920, height: 1080, codec: "avc".into() },
        ]
    }

    #[test]
    fn abr_starts_low_and_estimates_throughput() {
        let mut abr = AbrController14::new(variants(), 4.0, None, None).unwrap();
        let first = abr.decide14(0.0).unwrap();
        assert_eq!(first.reason, AbrReason14::Startup);
        assert_eq!(first.variant_id, "low");
        let estimate = abr.observe_download14(1_000_000, 1.0).unwrap();
        assert_eq!(estimate, 8_000_000.0);
        assert_eq!(abr.current_variant14().id, "low");
    }

    #[test]
    fn abr_up_switches_one_rung_after_streak_and_cooldown() {
        let mut abr = AbrController14::new(variants(), 4.0, None, None).unwrap();
        abr.observe_download14(1_000_000, 1.0).unwrap();
        assert_eq!(abr.decide14(20.0).unwrap().reason, AbrReason14::Hold);
        let up = abr.decide14(20.0).unwrap();
        assert_eq!(up.reason, AbrReason14::UpSwitch);
        assert_eq!(up.variant_id, "mid");
        assert_eq!(abr.decide14(20.0).unwrap().reason, AbrReason14::Cooldown);
        assert_eq!(abr.stats14().1, 1);
    }

    #[test]
    fn abr_panic_downshifts_on_low_buffer_and_caps_apply() {
        let mut abr = AbrController14::new(variants(), 4.0, Some(2_000_000), Some(720)).unwrap();
        abr.observe_download14(1_000_000, 1.0).unwrap();
        abr.decide14(20.0).unwrap();
        abr.decide14(20.0).unwrap();
        assert_eq!(abr.current_variant14().id, "mid");
        let panic = abr.decide14(1.0).unwrap();
        assert_eq!(panic.reason, AbrReason14::PanicDownshift);
        assert_eq!(panic.variant_id, "low");
        for _ in 0..6 {
            abr.decide14(20.0).unwrap();
        }
        assert_eq!(abr.current_variant14().id, "mid");
        assert_eq!(abr.stats14().2, 2);
        assert_eq!(abr.stats14().3, 1);
    }

    #[test]
    fn audio_session_validation_collects_category_errors() {
        let issues = validate_audio_session14(
            AudioCategory14::Playback,
            AudioMode14::Measurement,
            AudioOptions14 {
                duck_others: true,
                default_to_speaker: true,
                ..AudioOptions14::default()
            },
            true,
            true,
        );
        assert_eq!(issues.len(), 4);
        assert!(AudioSession14::new(
            AudioCategory14::Playback,
            AudioMode14::Measurement,
            AudioOptions14::default(),
            false,
            true,
        )
        .is_err());
    }

    #[test]
    fn audio_session_activation_and_routes_follow_options() {
        let mut session = AudioSession14::new(
            AudioCategory14::PlayAndRecord,
            AudioMode14::VideoChat,
            AudioOptions14 {
                mix_with_others: true,
                duck_others: true,
                allow_bluetooth: true,
                allow_airplay: true,
                ..AudioOptions14::default()
            },
            true,
            true,
        )
        .unwrap();
        assert_eq!(session.activate14(), OtherAudio14::Duck);
        let routes = session.available_routes14(true, true);
        assert!(routes.contains(&AudioRoute14::Receiver));
        assert!(routes.contains(&AudioRoute14::Bluetooth));
        assert!(routes.contains(&AudioRoute14::AirPlay));
        assert!(session.input_available14(true));
        assert!(session.begin_interruption14());
        assert!(!session.input_available14(true));
        assert!(session.end_interruption14(true));
        assert!(session.deactivate14(true));
    }

    #[test]
    fn audio_session_ambient_continues_other_audio() {
        let mut session = AudioSession14::new(
            AudioCategory14::Ambient,
            AudioMode14::Default,
            AudioOptions14::default(),
            false,
            true,
        )
        .unwrap();
        assert_eq!(session.activate14(), OtherAudio14::Continue);
        session
            .set_category14(
                AudioCategory14::SoloAmbient,
                AudioMode14::Default,
                AudioOptions14::default(),
                false,
                true,
            )
            .unwrap();
        assert_eq!(session.other_audio_action14(), OtherAudio14::Pause);
    }

    #[test]
    fn frame_rate_reduces_and_converts_24_to_30() {
        let source = FrameRate14::new(24000, 1001).unwrap();
        assert_eq!((source.numerator, source.denominator), (24000, 1001));
        let conversion = convert_frame_indices14(
            FrameRate14::new(24, 1).unwrap(),
            FrameRate14::new(30, 1).unwrap(),
            24,
        )
        .unwrap();
        assert_eq!(conversion.indices.len(), 30);
        assert_eq!(conversion.duplicates, 6);
        assert_eq!(conversion.drops, 0);
        assert_eq!(&conversion.indices[..5], &[0, 1, 2, 2, 3]);
    }

    #[test]
    fn frame_rate_downconversion_drops_and_blends() {
        let conversion = convert_frame_indices14(
            FrameRate14::new(30, 1).unwrap(),
            FrameRate14::new(24, 1).unwrap(),
            30,
        )
        .unwrap();
        assert_eq!(conversion.indices.len(), 24);
        assert_eq!(conversion.drops, 6);
        let (lower, upper, weight) = blend_weights14(
            FrameRate14::new(24, 1).unwrap(),
            FrameRate14::new(30, 1).unwrap(),
            1,
            24,
        )
        .unwrap();
        assert_eq!((lower, upper), (0, 1));
        assert!((weight - 0.7).abs() < 1e-9);
    }

    #[test]
    fn vfr_to_cfr_holds_latest_frame() {
        let out = vfr_to_cfr14(
            &[0.1, 0.25, 0.7],
            FrameRate14::new(10, 1).unwrap(),
            1.0,
        )
        .unwrap();
        assert_eq!(out.len(), 10);
        assert_eq!(out[0], None);
        assert_eq!(out[1], Some(0));
        assert_eq!(out[3], Some(1));
        assert_eq!(out[9], Some(2));
        assert!(vfr_to_cfr14(&[0.2, 0.1], FrameRate14::new(10, 1).unwrap(), 1.0).is_err());
    }

    fn metadata() -> TimedMetadata14 {
        TimedMetadata14::new(vec![
            TimedGroup14 {
                id: "en".into(),
                start: 0.0,
                duration: 10.0,
                locale: "en-US".into(),
                title: "Intro".into(),
                items: BTreeMap::from([("artist".into(), "A".into())]),
            },
            TimedGroup14 {
                id: "fr".into(),
                start: 0.0,
                duration: 10.0,
                locale: "fr".into(),
                title: "Intro FR".into(),
                items: BTreeMap::from([("artist".into(), "B".into())]),
            },
            TimedGroup14 {
                id: "next".into(),
                start: 10.5,
                duration: 5.0,
                locale: "en-US".into(),
                title: "Main".into(),
                items: BTreeMap::new(),
            },
        ])
        .unwrap()
    }

    #[test]
    fn metadata_locale_selection_prefers_exact_then_primary() {
        let meta = metadata();
        assert_eq!(meta.select14(1.0, &["fr-CA", "en"]).unwrap().id, "fr");
        assert_eq!(meta.select14(1.0, &["en-GB"]).unwrap().id, "en");
        assert_eq!(meta.item14(1.0, &["en"], "artist"), Some("A"));
        assert_eq!(meta.next_change14(1.0), Some(10.0));
        assert_eq!(meta.active14(10.25).len(), 0);
    }

    #[test]
    fn metadata_merge_adjacent_and_chapters() {
        let meta = TimedMetadata14::new(vec![
            TimedGroup14 {
                id: "a".into(),
                start: 0.0,
                duration: 5.0,
                locale: "en".into(),
                title: "One".into(),
                items: BTreeMap::new(),
            },
            TimedGroup14 {
                id: "b".into(),
                start: 5.25,
                duration: 5.0,
                locale: "en".into(),
                title: "One".into(),
                items: BTreeMap::new(),
            },
            TimedGroup14 {
                id: "c".into(),
                start: 12.0,
                duration: 3.0,
                locale: "en".into(),
                title: "Two".into(),
                items: BTreeMap::new(),
            },
        ])
        .unwrap();
        let merged = meta.merge_adjacent14(0.5).unwrap();
        assert_eq!(merged.groups14().len(), 2);
        assert_eq!(merged.groups14()[0].duration, 10.25);
        assert_eq!(
            merged.chapters14(),
            vec![(0.0, 12.0, "One".to_string()), (12.0, 15.0, "Two".to_string())]
        );
    }

    #[test]
    fn metadata_rejects_duplicate_ids() {
        let group = TimedGroup14 {
            id: "x".into(),
            start: 0.0,
            duration: 1.0,
            locale: String::new(),
            title: String::new(),
            items: BTreeMap::new(),
        };
        assert!(TimedMetadata14::new(vec![group.clone(), group]).is_err());
        assert!(AbrController14::new(Vec::new(), 4.0, None, None).is_err());
    }
}
