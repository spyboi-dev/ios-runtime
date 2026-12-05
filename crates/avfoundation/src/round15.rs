//! Round 15: audio mixing with ducking, video stabilization,
//! capture photo settings, and speech recognition sessions.

use std::collections::HashSet;
use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum Round15Error {
    Mixer(String),
    Stabilization(String),
    Photo(String),
    Speech(String),
}

impl fmt::Display for Round15Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Round15Error::Mixer(m) => write!(f, "audio mixer: {m}"),
            Round15Error::Stabilization(m) => write!(f, "video stabilization: {m}"),
            Round15Error::Photo(m) => write!(f, "photo settings: {m}"),
            Round15Error::Speech(m) => write!(f, "speech recognition: {m}"),
        }
    }
}

impl std::error::Error for Round15Error {}

pub type Round15Result<T> = Result<T, Round15Error>;

fn err_mix(msg: &str) -> Round15Error {
    Round15Error::Mixer(msg.to_string())
}
fn err_stab(msg: &str) -> Round15Error {
    Round15Error::Stabilization(msg.to_string())
}
fn err_photo(msg: &str) -> Round15Error {
    Round15Error::Photo(msg.to_string())
}
fn err_speech(msg: &str) -> Round15Error {
    Round15Error::Speech(msg.to_string())
}

fn finite(v: f64) -> bool {
    v.is_finite()
}

// ---------------------------------------------------------------------
// Audio mixing and ducking

#[derive(Debug, Clone, PartialEq)]
pub struct AudioTrack15 {
    pub id: String,
    pub samples: Vec<f64>,
    pub gain: f64,
    pub pan: f64,
    pub duckable: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MixerConfig15 {
    pub sample_rate: u32,
    pub duck_threshold: f64,
    pub duck_gain: f64,
    pub attack_seconds: f64,
    pub release_seconds: f64,
    pub limiter_ceiling: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MixResult15 {
    pub left: Vec<f64>,
    pub right: Vec<f64>,
    pub peak_before_limiter: f64,
    pub peak_after_limiter: f64,
    pub rms: f64,
    pub ducked_samples: usize,
    pub duck_events: usize,
    pub clipped_samples: usize,
}

fn pan_gains(pan: f64) -> (f64, f64) {
    let angle = (pan + 1.0) * std::f64::consts::FRAC_PI_4;
    (angle.cos(), angle.sin())
}

fn soft_limit(sample: f64, ceiling: f64) -> f64 {
    if sample.abs() <= ceiling {
        sample
    } else {
        sample.signum() * ceiling * (sample.abs() / ceiling).tanh()
    }
}

/// Mix tracks sample by sample. The first non-duckable track is the
/// sidechain: while its level is above threshold, duckable tracks
/// ramp toward the duck gain with attack/release smoothing. A soft
/// limiter keeps the stereo sum at or below the ceiling.
pub fn mix_tracks15(tracks: &[AudioTrack15], config: &MixerConfig15) -> Round15Result<MixResult15> {
    if tracks.is_empty() || config.sample_rate == 0 {
        return Err(err_mix("mixer needs tracks and a positive sample rate"));
    }
    if !finite(config.duck_threshold)
        || !(0.0..=1.0).contains(&config.duck_threshold)
        || !finite(config.duck_gain)
        || !(0.0..=1.0).contains(&config.duck_gain)
        || !finite(config.attack_seconds)
        || config.attack_seconds < 0.0
        || !finite(config.release_seconds)
        || config.release_seconds < 0.0
        || !finite(config.limiter_ceiling)
        || config.limiter_ceiling <= 0.0
        || config.limiter_ceiling > 1.0
    {
        return Err(err_mix("mixer configuration values are invalid"));
    }
    let mut ids = HashSet::new();
    let mut frames = 0usize;
    for track in tracks {
        if track.id.trim().is_empty() || !ids.insert(track.id.clone()) {
            return Err(err_mix("track ids must be unique and non-empty"));
        }
        if !finite(track.gain) || track.gain < 0.0 || !finite(track.pan) || !(-1.0..=1.0).contains(&track.pan) {
            return Err(err_mix(&format!("track {} has invalid gain or pan", track.id)));
        }
        if track.samples.iter().any(|s| !finite(*s)) {
            return Err(err_mix(&format!("track {} has non-finite samples", track.id)));
        }
        frames = frames.max(track.samples.len());
    }
    if frames == 0 {
        return Err(err_mix("tracks contain no samples"));
    }
    let sidechain = tracks.iter().position(|track| !track.duckable);
    let attack = if config.attack_seconds == 0.0 {
        1.0
    } else {
        1.0 - (-1.0 / (config.attack_seconds * config.sample_rate as f64)).exp()
    };
    let release = if config.release_seconds == 0.0 {
        1.0
    } else {
        1.0 - (-1.0 / (config.release_seconds * config.sample_rate as f64)).exp()
    };

    let mut duck_gain = 1.0f64;
    let mut was_ducking = false;
    let mut ducked_samples = 0usize;
    let mut duck_events = 0usize;
    let mut left = Vec::with_capacity(frames);
    let mut right = Vec::with_capacity(frames);
    let mut peak_before = 0.0f64;
    let mut peak_after = 0.0f64;
    let mut clipped_samples = 0usize;
    let mut square_sum = 0.0f64;

    for frame in 0..frames {
        let sidechain_level = sidechain
            .map(|index| tracks[index].samples.get(frame).copied().unwrap_or(0.0).abs() * tracks[index].gain)
            .unwrap_or(0.0);
        let ducking = sidechain_level > config.duck_threshold;
        if ducking && !was_ducking {
            duck_events += 1;
        }
        was_ducking = ducking;
        let target = if ducking { config.duck_gain } else { 1.0 };
        let coefficient = if target < duck_gain { attack } else { release };
        duck_gain += (target - duck_gain) * coefficient;
        if duck_gain < 0.999 {
            ducked_samples += 1;
        }

        let mut l = 0.0;
        let mut r = 0.0;
        for (index, track) in tracks.iter().enumerate() {
            let sample = track.samples.get(frame).copied().unwrap_or(0.0);
            let gain = track.gain * if track.duckable && Some(index) != sidechain { duck_gain } else { 1.0 };
            let (pan_l, pan_r) = pan_gains(track.pan);
            l += sample * gain * pan_l;
            r += sample * gain * pan_r;
        }
        peak_before = peak_before.max(l.abs()).max(r.abs());
        if l.abs() > config.limiter_ceiling || r.abs() > config.limiter_ceiling {
            clipped_samples += 1;
        }
        let limited_l = soft_limit(l, config.limiter_ceiling);
        let limited_r = soft_limit(r, config.limiter_ceiling);
        peak_after = peak_after.max(limited_l.abs()).max(limited_r.abs());
        square_sum += limited_l * limited_l + limited_r * limited_r;
        left.push(limited_l);
        right.push(limited_r);
    }

    Ok(MixResult15 {
        left,
        right,
        peak_before_limiter: peak_before,
        peak_after_limiter: peak_after,
        rms: (square_sum / (frames as f64 * 2.0)).sqrt(),
        ducked_samples,
        duck_events,
        clipped_samples,
    })
}

// ---------------------------------------------------------------------
// Video stabilization

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MotionSample15 {
    pub timestamp: f64,
    pub dx: f64,
    pub dy: f64,
    pub rotation: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StabilizationConfig15 {
    pub smoothing_radius: usize,
    pub max_correction_px: f64,
    pub max_rotation: f64,
    pub crop_margin_px: f64,
    pub rolling_shutter: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StabilizedFrame15 {
    pub timestamp: f64,
    pub correction_x: f64,
    pub correction_y: f64,
    pub correction_rotation: f64,
    pub crop_x: f64,
    pub crop_y: f64,
    pub limited: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StabilizationResult15 {
    pub frames: Vec<StabilizedFrame15>,
    pub original_jitter: f64,
    pub residual_jitter: f64,
    pub limited_frames: usize,
    pub required_crop_px: f64,
}

fn jitter(values: &[f64]) -> f64 {
    if values.len() < 2 {
        return 0.0;
    }
    values
        .windows(2)
        .map(|pair| (pair[1] - pair[0]).abs())
        .sum::<f64>()
        / (values.len() - 1) as f64
}

/// Smooth the accumulated camera path with a centered moving
/// average, then correct each frame by the difference between the
/// smoothed and original paths. Corrections are clamped to the
/// available crop margin; clamped frames are reported as limited.
pub fn stabilize_video15(
    samples: &[MotionSample15],
    config: &StabilizationConfig15,
) -> Round15Result<StabilizationResult15> {
    if samples.len() < 2 {
        return Err(err_stab("stabilization needs at least two motion samples"));
    }
    if !finite(config.max_correction_px)
        || config.max_correction_px < 0.0
        || !finite(config.max_rotation)
        || config.max_rotation < 0.0
        || !finite(config.crop_margin_px)
        || config.crop_margin_px < 0.0
        || !finite(config.rolling_shutter)
        || config.rolling_shutter < 0.0
    {
        return Err(err_stab("stabilization limits must be finite and non-negative"));
    }
    for sample in samples {
        if ![sample.timestamp, sample.dx, sample.dy, sample.rotation]
            .iter()
            .all(|v| finite(*v))
        {
            return Err(err_stab("motion samples must be finite"));
        }
    }
    for pair in samples.windows(2) {
        if pair[1].timestamp <= pair[0].timestamp {
            return Err(err_stab("motion timestamps must increase"));
        }
    }

    let mut path_x = Vec::with_capacity(samples.len());
    let mut path_y = Vec::with_capacity(samples.len());
    let mut path_r = Vec::with_capacity(samples.len());
    let (mut x, mut y, mut r) = (0.0, 0.0, 0.0);
    for sample in samples {
        x += sample.dx;
        y += sample.dy;
        r += sample.rotation;
        path_x.push(x);
        path_y.push(y);
        path_r.push(r);
    }
    let smooth = |values: &[f64], index: usize| {
        let start = index.saturating_sub(config.smoothing_radius);
        let end = (index + config.smoothing_radius).min(values.len() - 1);
        values[start..=end].iter().sum::<f64>() / (end - start + 1) as f64
    };

    let correction_limit = config.max_correction_px.min(config.crop_margin_px);
    let mut frames = Vec::with_capacity(samples.len());
    let mut corrected_x = Vec::with_capacity(samples.len());
    let mut corrected_y = Vec::with_capacity(samples.len());
    let mut limited_frames = 0usize;
    let mut required_crop = 0.0f64;
    for index in 0..samples.len() {
        let raw_x = smooth(&path_x, index) - path_x[index];
        let raw_y = smooth(&path_y, index) - path_y[index];
        let raw_r = smooth(&path_r, index) - path_r[index];
        required_crop = required_crop.max(raw_x.abs()).max(raw_y.abs());
        let correction_x = raw_x.clamp(-correction_limit, correction_limit);
        let correction_y = raw_y.clamp(-correction_limit, correction_limit);
        let correction_r = raw_r.clamp(-config.max_rotation, config.max_rotation);
        let limited = (correction_x - raw_x).abs() > 1e-12
            || (correction_y - raw_y).abs() > 1e-12
            || (correction_r - raw_r).abs() > 1e-12;
        if limited {
            limited_frames += 1;
        }
        corrected_x.push(path_x[index] + correction_x);
        corrected_y.push(path_y[index] + correction_y);
        frames.push(StabilizedFrame15 {
            timestamp: samples[index].timestamp,
            correction_x,
            correction_y,
            correction_rotation: correction_r + samples[index].rotation * config.rolling_shutter,
            crop_x: config.crop_margin_px - correction_x,
            crop_y: config.crop_margin_px - correction_y,
            limited,
        });
    }

    Ok(StabilizationResult15 {
        frames,
        original_jitter: jitter(&path_x) + jitter(&path_y),
        residual_jitter: jitter(&corrected_x) + jitter(&corrected_y),
        limited_frames,
        required_crop_px: required_crop,
    })
}

// ---------------------------------------------------------------------
// Capture photo settings

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PhotoCodec15 {
    Heif,
    Jpeg,
    ProRes,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlashMode15 {
    Off,
    On,
    Auto,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QualityPriority15 {
    Speed,
    Balanced,
    Quality,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PhotoDevice15 {
    pub max_width: u32,
    pub max_height: u32,
    pub codecs: Vec<PhotoCodec15>,
    pub flash_available: bool,
    pub hdr_available: bool,
    pub depth_available: bool,
    pub live_photo_available: bool,
    pub max_burst: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PhotoRequest15 {
    pub width: u32,
    pub height: u32,
    pub codec: PhotoCodec15,
    pub flash: FlashMode15,
    pub hdr: bool,
    pub depth: bool,
    pub live_photo: bool,
    pub burst_count: u32,
    pub quality: QualityPriority15,
    pub allow_fallbacks: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PhotoSettings15 {
    pub width: u32,
    pub height: u32,
    pub codec: PhotoCodec15,
    pub flash: FlashMode15,
    pub hdr: bool,
    pub depth: bool,
    pub live_photo: bool,
    pub burst_count: u32,
    pub estimated_bytes: u64,
    pub fallbacks: Vec<String>,
}

fn bytes_per_pixel(codec: PhotoCodec15, quality: QualityPriority15) -> f64 {
    let base = match codec {
        PhotoCodec15::Heif => 0.28,
        PhotoCodec15::Jpeg => 0.45,
        PhotoCodec15::ProRes => 2.2,
    };
    base * match quality {
        QualityPriority15::Speed => 0.75,
        QualityPriority15::Balanced => 1.0,
        QualityPriority15::Quality => 1.35,
    }
}

/// Negotiate photo capture settings against device capabilities.
/// Unsupported features either fall back with a named note or refuse,
/// depending on the request. Dimensions scale down proportionally
/// to the device maximum.
pub fn negotiate_photo_settings15(
    device: &PhotoDevice15,
    request: &PhotoRequest15,
) -> Round15Result<PhotoSettings15> {
    if device.max_width == 0 || device.max_height == 0 || device.codecs.is_empty() || device.max_burst == 0 {
        return Err(err_photo("photo device capabilities are incomplete"));
    }
    if request.width == 0 || request.height == 0 || request.burst_count == 0 {
        return Err(err_photo("photo request dimensions and burst count must be positive"));
    }
    let mut fallbacks = Vec::new();
    let refuse_or_fallback = |message: &str, fallbacks: &mut Vec<String>| -> Round15Result<()> {
        if request.allow_fallbacks {
            fallbacks.push(message.to_string());
            Ok(())
        } else {
            Err(err_photo(message))
        }
    };

    let scale = (device.max_width as f64 / request.width as f64)
        .min(device.max_height as f64 / request.height as f64)
        .min(1.0);
    let width = ((request.width as f64 * scale).round() as u32).max(1);
    let height = ((request.height as f64 * scale).round() as u32).max(1);
    if scale < 1.0 {
        refuse_or_fallback("dimensions scaled to device maximum", &mut fallbacks)?;
    }

    let codec = if device.codecs.contains(&request.codec) {
        request.codec
    } else {
        refuse_or_fallback("requested codec unavailable; using first device codec", &mut fallbacks)?;
        device.codecs[0]
    };
    let flash = if request.flash != FlashMode15::Off && !device.flash_available {
        refuse_or_fallback("flash unavailable; flash disabled", &mut fallbacks)?;
        FlashMode15::Off
    } else {
        request.flash
    };
    let hdr = if request.hdr && !device.hdr_available {
        refuse_or_fallback("HDR unavailable; HDR disabled", &mut fallbacks)?;
        false
    } else {
        request.hdr
    };
    let depth = if request.depth && !device.depth_available {
        refuse_or_fallback("depth unavailable; depth disabled", &mut fallbacks)?;
        false
    } else {
        request.depth
    };
    let live_photo = if request.live_photo && !device.live_photo_available {
        refuse_or_fallback("Live Photo unavailable; Live Photo disabled", &mut fallbacks)?;
        false
    } else {
        request.live_photo
    };
    let burst_count = if request.burst_count > device.max_burst {
        refuse_or_fallback("burst count capped to device maximum", &mut fallbacks)?;
        device.max_burst
    } else {
        request.burst_count
    };
    if depth && codec == PhotoCodec15::Jpeg && !request.allow_fallbacks {
        return Err(err_photo("depth data requires HEIF or ProRes in this model"));
    }

    let mut estimated = width as f64 * height as f64 * bytes_per_pixel(codec, request.quality);
    if depth {
        estimated *= 1.18;
    }
    if live_photo {
        estimated += 1_500_000.0;
    }
    estimated *= burst_count as f64;

    Ok(PhotoSettings15 {
        width,
        height,
        codec,
        flash,
        hdr,
        depth,
        live_photo,
        burst_count,
        estimated_bytes: estimated.round() as u64,
        fallbacks,
    })
}

// ---------------------------------------------------------------------
// Speech recognition sessions

#[derive(Debug, Clone, PartialEq)]
pub struct SpeechAlternative15 {
    pub transcript: String,
    pub confidence: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SpeechSegment15 {
    pub text: String,
    pub confidence: f64,
    pub start: f64,
    pub end: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SpeechResult15 {
    pub transcript: String,
    pub is_final: bool,
    pub confidence: f64,
    pub alternatives: Vec<SpeechAlternative15>,
    pub segments: Vec<SpeechSegment15>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpeechState15 {
    Idle,
    Listening,
    Finalized,
    Cancelled,
    Failed,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SpeechSession15 {
    pub locale: String,
    pub state: SpeechState15,
    pub silence_timeout: f64,
    pub adds_punctuation: bool,
    contextual_strings: Vec<String>,
    segments: Vec<SpeechSegment15>,
    partial: Option<SpeechSegment15>,
    last_audio_time: f64,
    silence_started: Option<f64>,
    pub endpointed: bool,
}

impl SpeechSession15 {
    pub fn new(locale: &str, silence_timeout: f64) -> Round15Result<Self> {
        if locale.trim().is_empty() || !finite(silence_timeout) || silence_timeout <= 0.0 {
            return Err(err_speech("speech locale and silence timeout must be valid"));
        }
        Ok(SpeechSession15 {
            locale: locale.to_string(),
            state: SpeechState15::Idle,
            silence_timeout,
            adds_punctuation: true,
            contextual_strings: Vec::new(),
            segments: Vec::new(),
            partial: None,
            last_audio_time: 0.0,
            silence_started: None,
            endpointed: false,
        })
    }

    pub fn add_contextual_string15(&mut self, value: &str) -> Round15Result<()> {
        if value.trim().is_empty() {
            return Err(err_speech("contextual string must be non-empty"));
        }
        if !self.contextual_strings.iter().any(|existing| existing.eq_ignore_ascii_case(value)) {
            self.contextual_strings.push(value.to_string());
        }
        Ok(())
    }

    pub fn start15(&mut self) -> Round15Result<()> {
        if self.state != SpeechState15::Idle {
            return Err(err_speech("speech session can only start from idle"));
        }
        self.state = SpeechState15::Listening;
        Ok(())
    }

    fn bias_text(&self, text: &str) -> String {
        let mut words: Vec<String> = text.split_whitespace().map(str::to_string).collect();
        for word in &mut words {
            let stripped = word.trim_matches(|c: char| !c.is_alphanumeric()).to_string();
            if let Some(context) = self
                .contextual_strings
                .iter()
                .find(|context| context.eq_ignore_ascii_case(&stripped))
            {
                *word = context.clone();
            }
        }
        words.join(" ")
    }

    fn format_transcript(&self, text: &str, is_final: bool) -> String {
        let biased = self.bias_text(text.trim());
        if biased.is_empty() {
            return biased;
        }
        let mut chars = biased.chars();
        let first = chars.next().unwrap().to_uppercase().collect::<String>();
        let mut formatted = first + chars.as_str();
        if is_final && self.adds_punctuation && !formatted.ends_with(['.', '!', '?']) {
            formatted.push('.');
        }
        formatted
    }

    fn current_result(&self, is_final: bool) -> SpeechResult15 {
        let mut segments = self.segments.clone();
        if let Some(partial) = &self.partial {
            segments.push(partial.clone());
        }
        let raw = segments
            .iter()
            .map(|segment| segment.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        let confidence = if segments.is_empty() {
            0.0
        } else {
            segments.iter().map(|segment| segment.confidence).sum::<f64>() / segments.len() as f64
        };
        let transcript = self.format_transcript(&raw, is_final);
        let mut alternatives = vec![SpeechAlternative15 {
            transcript: transcript.clone(),
            confidence,
        }];
        if confidence < 0.9 && !transcript.is_empty() {
            alternatives.push(SpeechAlternative15 {
                transcript: transcript.trim_end_matches('.').to_string(),
                confidence: confidence * 0.85,
            });
        }
        SpeechResult15 {
            transcript,
            is_final,
            confidence,
            alternatives,
            segments,
        }
    }

    /// Append a recognized segment. Non-final segments replace the
    /// current partial; final segments commit and clear it.
    pub fn append_segment15(
        &mut self,
        text: &str,
        confidence: f64,
        start: f64,
        end: f64,
        is_final_segment: bool,
    ) -> Round15Result<SpeechResult15> {
        if self.state != SpeechState15::Listening {
            return Err(err_speech("speech session is not listening"));
        }
        if text.trim().is_empty()
            || !finite(confidence)
            || !(0.0..=1.0).contains(&confidence)
            || !finite(start)
            || !finite(end)
            || start < 0.0
            || end < start
            || start < self.last_audio_time
        {
            return Err(err_speech("speech segment values are invalid or out of order"));
        }
        let segment = SpeechSegment15 {
            text: text.trim().to_string(),
            confidence,
            start,
            end,
        };
        self.last_audio_time = end;
        self.silence_started = None;
        if is_final_segment {
            if let Some(partial) = self.partial.take() {
                if segment.start >= partial.end {
                    self.segments.push(partial);
                }
            }
            self.segments.push(segment);
        } else {
            self.partial = Some(segment);
        }
        Ok(self.current_result(false))
    }

    /// Advance the audio clock. Silence longer than the timeout
    /// endpoints the session and finalizes any partial segment.
    pub fn advance_audio15(&mut self, timestamp: f64, has_speech: bool) -> Round15Result<Option<SpeechResult15>> {
        if self.state != SpeechState15::Listening {
            return Err(err_speech("speech session is not listening"));
        }
        if !finite(timestamp) || timestamp < self.last_audio_time {
            return Err(err_speech("audio timestamp must not move backwards"));
        }
        self.last_audio_time = timestamp;
        if has_speech {
            self.silence_started = None;
            return Ok(None);
        }
        let silence_started = *self.silence_started.get_or_insert(timestamp);
        if timestamp - silence_started >= self.silence_timeout {
            self.endpointed = true;
            return Ok(Some(self.finish15()?));
        }
        Ok(None)
    }

    pub fn finish15(&mut self) -> Round15Result<SpeechResult15> {
        if self.state != SpeechState15::Listening {
            return Err(err_speech("speech session is not listening"));
        }
        if let Some(partial) = self.partial.take() {
            self.segments.push(partial);
        }
        self.state = SpeechState15::Finalized;
        Ok(self.current_result(true))
    }

    pub fn cancel15(&mut self) {
        self.state = SpeechState15::Cancelled;
        self.partial = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mixer_config() -> MixerConfig15 {
        MixerConfig15 {
            sample_rate: 48_000,
            duck_threshold: 0.2,
            duck_gain: 0.25,
            attack_seconds: 0.001,
            release_seconds: 0.01,
            limiter_ceiling: 0.9,
        }
    }

    #[test]
    fn mixer_ducks_music_under_voice() {
        let voice = AudioTrack15 {
            id: "voice".into(),
            samples: vec![0.0; 100].into_iter().chain(vec![0.8; 100]).collect(),
            gain: 1.0,
            pan: 0.0,
            duckable: false,
        };
        let music = AudioTrack15 {
            id: "music".into(),
            samples: vec![0.5; 200],
            gain: 1.0,
            pan: 0.0,
            duckable: true,
        };
        let mixed = mix_tracks15(&[voice, music], &mixer_config()).unwrap();
        assert_eq!(mixed.duck_events, 1);
        assert!(mixed.ducked_samples > 50);
        assert!(mixed.left[50] > mixed.left[150] - 0.8);
        assert!(mixed.left[150] < 0.75);
    }

    #[test]
    fn mixer_pan_law_moves_energy() {
        let left_track = AudioTrack15 {
            id: "left".into(),
            samples: vec![1.0; 8],
            gain: 0.5,
            pan: -1.0,
            duckable: false,
        };
        let mixed = mix_tracks15(&[left_track], &mixer_config()).unwrap();
        assert!(mixed.left[0] > 0.49);
        assert!(mixed.right[0].abs() < 1e-12);
    }

    #[test]
    fn mixer_limiter_bounds_peak() {
        let tracks = vec![
            AudioTrack15 { id: "a".into(), samples: vec![1.0; 16], gain: 1.0, pan: 0.0, duckable: false },
            AudioTrack15 { id: "b".into(), samples: vec![1.0; 16], gain: 1.0, pan: 0.0, duckable: false },
        ];
        let mixed = mix_tracks15(&tracks, &mixer_config()).unwrap();
        assert!(mixed.peak_before_limiter > 0.9);
        assert!(mixed.peak_after_limiter <= 0.9);
        assert_eq!(mixed.clipped_samples, 16);
        assert!(mixed.rms > 0.0);
    }

    #[test]
    fn mixer_rejects_duplicate_tracks_and_bad_samples() {
        let track = AudioTrack15 { id: "a".into(), samples: vec![0.0], gain: 1.0, pan: 0.0, duckable: false };
        assert!(mix_tracks15(&[track.clone(), track], &mixer_config()).is_err());
        let bad = AudioTrack15 { id: "b".into(), samples: vec![f64::NAN], gain: 1.0, pan: 0.0, duckable: false };
        assert!(mix_tracks15(&[bad], &mixer_config()).is_err());
    }

    fn motion_samples() -> Vec<MotionSample15> {
        (0..12)
            .map(|i| MotionSample15 {
                timestamp: i as f64 / 30.0,
                dx: if i % 2 == 0 { 3.0 } else { -3.0 },
                dy: if i % 3 == 0 { 2.0 } else { -1.0 },
                rotation: if i % 2 == 0 { 0.01 } else { -0.01 },
            })
            .collect()
    }

    #[test]
    fn stabilization_reduces_jitter() {
        let result = stabilize_video15(
            &motion_samples(),
            &StabilizationConfig15 {
                smoothing_radius: 3,
                max_correction_px: 10.0,
                max_rotation: 0.1,
                crop_margin_px: 12.0,
                rolling_shutter: 0.0,
            },
        )
        .unwrap();
        assert!(result.residual_jitter < result.original_jitter);
        assert_eq!(result.frames.len(), 12);
    }

    #[test]
    fn stabilization_reports_limited_frames() {
        let result = stabilize_video15(
            &motion_samples(),
            &StabilizationConfig15 {
                smoothing_radius: 4,
                max_correction_px: 0.5,
                max_rotation: 0.001,
                crop_margin_px: 0.5,
                rolling_shutter: 0.0,
            },
        )
        .unwrap();
        assert!(result.limited_frames > 0);
        assert!(result.required_crop_px > 0.5);
        assert!(result.frames.iter().all(|f| f.correction_x.abs() <= 0.5));
    }

    #[test]
    fn stabilization_crop_origin_tracks_correction() {
        let result = stabilize_video15(
            &motion_samples(),
            &StabilizationConfig15 {
                smoothing_radius: 2,
                max_correction_px: 10.0,
                max_rotation: 0.1,
                crop_margin_px: 12.0,
                rolling_shutter: 0.5,
            },
        )
        .unwrap();
        for frame in &result.frames {
            assert!((frame.crop_x - (12.0 - frame.correction_x)).abs() < 1e-12);
            assert!((frame.crop_y - (12.0 - frame.correction_y)).abs() < 1e-12);
        }
    }

    #[test]
    fn stabilization_rejects_backwards_timestamps() {
        let mut samples = motion_samples();
        samples[3].timestamp = samples[2].timestamp;
        assert!(stabilize_video15(
            &samples,
            &StabilizationConfig15 {
                smoothing_radius: 2,
                max_correction_px: 1.0,
                max_rotation: 0.1,
                crop_margin_px: 1.0,
                rolling_shutter: 0.0,
            },
        )
        .is_err());
    }

    fn device() -> PhotoDevice15 {
        PhotoDevice15 {
            max_width: 4000,
            max_height: 3000,
            codecs: vec![PhotoCodec15::Heif, PhotoCodec15::Jpeg],
            flash_available: true,
            hdr_available: true,
            depth_available: true,
            live_photo_available: false,
            max_burst: 10,
        }
    }

    fn request() -> PhotoRequest15 {
        PhotoRequest15 {
            width: 8000,
            height: 6000,
            codec: PhotoCodec15::ProRes,
            flash: FlashMode15::Auto,
            hdr: true,
            depth: true,
            live_photo: true,
            burst_count: 20,
            quality: QualityPriority15::Quality,
            allow_fallbacks: true,
        }
    }

    #[test]
    fn photo_settings_scale_and_fall_back() {
        let settings = negotiate_photo_settings15(&device(), &request()).unwrap();
        assert_eq!(settings.width, 4000);
        assert_eq!(settings.height, 3000);
        assert_eq!(settings.codec, PhotoCodec15::Heif);
        assert!(!settings.live_photo);
        assert_eq!(settings.burst_count, 10);
        assert!(settings.fallbacks.len() >= 3);
        assert!(settings.estimated_bytes > 0);
    }

    #[test]
    fn photo_settings_refuse_without_fallbacks() {
        let mut strict = request();
        strict.allow_fallbacks = false;
        assert!(negotiate_photo_settings15(&device(), &strict).is_err());
    }

    #[test]
    fn photo_estimate_grows_with_quality_and_burst() {
        let mut base = request();
        base.width = 1000;
        base.height = 1000;
        base.codec = PhotoCodec15::Heif;
        base.live_photo = false;
        base.burst_count = 1;
        base.quality = QualityPriority15::Speed;
        let speed = negotiate_photo_settings15(&device(), &base).unwrap();
        base.quality = QualityPriority15::Quality;
        base.burst_count = 3;
        let quality = negotiate_photo_settings15(&device(), &base).unwrap();
        assert!(quality.estimated_bytes > speed.estimated_bytes * 3);
    }

    #[test]
    fn speech_partial_then_final_formats_transcript() {
        let mut session = SpeechSession15::new("en-US", 1.0).unwrap();
        session.start15().unwrap();
        let partial = session.append_segment15("hello", 0.8, 0.0, 0.5, false).unwrap();
        assert_eq!(partial.transcript, "Hello");
        assert!(!partial.is_final);
        session.append_segment15("world", 0.9, 0.5, 1.0, true).unwrap();
        let finished = session.finish15().unwrap();
        assert_eq!(finished.transcript, "Hello world.");
        assert!(finished.is_final);
        assert_eq!(session.state, SpeechState15::Finalized);
    }

    #[test]
    fn speech_contextual_strings_bias_spelling() {
        let mut session = SpeechSession15::new("en-US", 1.0).unwrap();
        session.add_contextual_string15("Spyboy").unwrap();
        session.start15().unwrap();
        let result = session.append_segment15("spyboy ships it", 0.7, 0.0, 1.0, true).unwrap();
        assert!(result.transcript.starts_with("Spyboy"));
        assert!(result.alternatives.len() > 1);
    }

    #[test]
    fn speech_silence_endpoints_session() {
        let mut session = SpeechSession15::new("en-US", 0.5).unwrap();
        session.start15().unwrap();
        session.append_segment15("done", 0.95, 0.0, 0.4, false).unwrap();
        assert!(session.advance_audio15(0.4, false).unwrap().is_none());
        let result = session.advance_audio15(0.95, false).unwrap().unwrap();
        assert!(result.is_final);
        assert!(session.endpointed);
        assert_eq!(result.transcript, "Done.");
    }

    #[test]
    fn speech_rejects_out_of_order_segments() {
        let mut session = SpeechSession15::new("en-US", 1.0).unwrap();
        session.start15().unwrap();
        session.append_segment15("first", 0.9, 1.0, 2.0, true).unwrap();
        assert!(session.append_segment15("second", 0.9, 1.5, 2.5, true).is_err());
    }

    #[test]
    fn speech_cancel_discards_partial() {
        let mut session = SpeechSession15::new("en-US", 1.0).unwrap();
        session.start15().unwrap();
        session.append_segment15("partial", 0.5, 0.0, 0.5, false).unwrap();
        session.cancel15();
        assert_eq!(session.state, SpeechState15::Cancelled);
        assert!(session.finish15().is_err());
    }
}
