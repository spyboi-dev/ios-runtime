//! Round 8: adaptive bitrate selection over HLS variants,
//! MP4 edit-list time mapping, chapter extraction from timed
//! metadata, and audio-session interruption policy.

use std::fmt;

use crate::round6::{HlsMaster6, HlsVariant6};
use crate::round7::{MetadataGroup7, MetadataValue7};

#[derive(Debug, Clone, PartialEq)]
pub enum Round8Error {
    InvalidAbr(String),
    InvalidEditList(String),
    InvalidChapters(String),
    InvalidInterruption(String),
}

impl fmt::Display for Round8Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Round8Error::InvalidAbr(m) => write!(f, "invalid abr: {m}"),
            Round8Error::InvalidEditList(m) => write!(f, "invalid edit list: {m}"),
            Round8Error::InvalidChapters(m) => write!(f, "invalid chapters: {m}"),
            Round8Error::InvalidInterruption(m) => write!(f, "invalid interruption: {m}"),
        }
    }
}

impl std::error::Error for Round8Error {}

pub type Round8Result<T> = Result<T, Round8Error>;

// ----------------------------------------------------------------
// Bandwidth estimation and adaptive variant selection
// ----------------------------------------------------------------

/// A throughput estimator over segment downloads. Each
/// completed segment contributes its measured rate; the
/// estimate is an exponentially weighted moving average in
/// the log domain, which tracks multiplicative changes and
/// resists single-segment spikes.
#[derive(Debug, Clone, PartialEq)]
pub struct BandwidthEstimator8 {
    /// Weight of the newest sample, 0..1.
    pub alpha: f64,
    log_estimate: Option<f64>,
    pub samples: u64,
    pub bytes_total: u64,
    pub seconds_total: f64,
}

impl BandwidthEstimator8 {
    pub fn new8(alpha: f64) -> Round8Result<BandwidthEstimator8> {
        if !(0.0..=1.0).contains(&alpha) || alpha == 0.0 {
            return Err(Round8Error::InvalidAbr(format!(
                "alpha {alpha} is outside (0, 1]"
            )));
        }
        Ok(BandwidthEstimator8 {
            alpha,
            log_estimate: None,
            samples: 0,
            bytes_total: 0,
            seconds_total: 0.0,
        })
    }

    /// Record one downloaded segment. Returns the measured
    /// rate for the segment in bits per second.
    pub fn record_segment8(&mut self, bytes: u64, seconds: f64) -> Round8Result<f64> {
        if bytes == 0 || !seconds.is_finite() || seconds <= 0.0 {
            return Err(Round8Error::InvalidAbr(
                "segment size and duration must be positive".to_string(),
            ));
        }
        let rate = bytes as f64 * 8.0 / seconds;
        let log_rate = rate.ln();
        self.log_estimate = Some(match self.log_estimate {
            None => log_rate,
            Some(current) => current + self.alpha * (log_rate - current),
        });
        self.samples += 1;
        self.bytes_total += bytes;
        self.seconds_total += seconds;
        Ok(rate)
    }

    /// The current estimate in bits per second, if any
    /// segment has been recorded.
    pub fn estimate_bps8(&self) -> Option<f64> {
        self.log_estimate.map(|l| l.exp())
    }

    /// The lifetime average rate (total bytes over total
    /// time), for comparison with the smoothed estimate.
    pub fn average_bps8(&self) -> Option<f64> {
        if self.seconds_total > 0.0 {
            Some(self.bytes_total as f64 * 8.0 / self.seconds_total)
        } else {
            None
        }
    }
}

/// Why the selector picked a variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickReason8 {
    /// First pick: the lowest variant, to start fast.
    Startup,
    /// The estimate fell below the current variant's
    /// bandwidth: switch down immediately.
    SwitchDown,
    /// The estimate sustained headroom over the next
    /// variant: switch up.
    SwitchUp,
    /// Keep the current variant.
    Hold,
    /// No estimate yet and a current variant exists.
    NoEstimate,
}

/// One variant decision.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VariantPick8 {
    /// Index into the master's variant list.
    pub index: usize,
    pub reason: PickReason8,
    /// Estimate used for the decision, if any.
    pub estimate_bps: Option<f64>,
}

/// Adaptive selector over an HLS master's variants.
///
/// Rules:
/// - Only variants whose codecs are all in the supported
///   set (when a set is given) and whose resolution fits
///   the caps are eligible. If none are eligible, the
///   lowest-bandwidth variant is used so playback can
///   still start.
/// - The first pick is the lowest eligible variant.
/// - Switching down happens as soon as the estimate drops
///   below the current variant's bandwidth times the
///   safety factor.
/// - Switching up requires the estimate to exceed the
///   candidate's bandwidth by the up-margin for
///   `up_streak` consecutive decisions (hysteresis), and
///   moves one step at a time.
#[derive(Debug, Clone, PartialEq)]
pub struct AbrSelector8 {
    variants: Vec<HlsVariant6>,
    /// Supported codec prefixes (e.g. "avc1", "mp4a").
    /// Empty means every codec is supported.
    pub supported_codecs: Vec<String>,
    pub max_width: Option<u32>,
    pub max_height: Option<u32>,
    /// Fraction of the estimate treated as usable.
    pub safety_factor: f64,
    /// Headroom multiple required to switch up.
    pub up_margin: f64,
    /// Consecutive qualifying decisions before switching up.
    pub up_streak: u32,
    current: Option<usize>,
    up_streak_seen: u32,
    pub picks: u64,
}

impl AbrSelector8 {
    pub fn new8(master: &HlsMaster6) -> Round8Result<AbrSelector8> {
        if master.variants.is_empty() {
            return Err(Round8Error::InvalidAbr(
                "master playlist has no variants".to_string(),
            ));
        }
        let mut variants = master.variants.clone();
        variants.sort_by_key(|v| v.bandwidth);
        Ok(AbrSelector8 {
            variants,
            supported_codecs: Vec::new(),
            max_width: None,
            max_height: None,
            safety_factor: 0.8,
            up_margin: 1.25,
            up_streak: 3,
            current: None,
            up_streak_seen: 0,
            picks: 0,
        })
    }

    fn eligible(&self, variant: &HlsVariant6) -> bool {
        if let Some((w, h)) = variant.resolution {
            if self.max_width.map(|max| w > max).unwrap_or(false) {
                return false;
            }
            if self.max_height.map(|max| h > max).unwrap_or(false) {
                return false;
            }
        }
        if !self.supported_codecs.is_empty() {
            for codec in variant.codecs.split(',') {
                let codec = codec.trim();
                if codec.is_empty() {
                    continue;
                }
                let supported = self
                    .supported_codecs
                    .iter()
                    .any(|prefix| codec.starts_with(prefix.as_str()));
                if !supported {
                    return false;
                }
            }
        }
        true
    }

    /// Eligible variant indexes in bandwidth order. Falls
    /// back to the single lowest variant when nothing is
    /// eligible.
    pub fn eligible_indexes8(&self) -> Vec<usize> {
        let eligible: Vec<usize> = self
            .variants
            .iter()
            .enumerate()
            .filter(|(_, v)| self.eligible(v))
            .map(|(i, _)| i)
            .collect();
        if eligible.is_empty() {
            vec![0]
        } else {
            eligible
        }
    }

    pub fn current_index8(&self) -> Option<usize> {
        self.current
    }

    pub fn variant8(&self, index: usize) -> Option<&HlsVariant6> {
        self.variants.get(index)
    }

    /// Decide the variant for the next segment given the
    /// current throughput estimate.
    pub fn select8(&mut self, estimate_bps: Option<f64>) -> VariantPick8 {
        self.picks += 1;
        let eligible = self.eligible_indexes8();
        let current = match self.current {
            None => {
                let index = eligible[0];
                self.current = Some(index);
                return VariantPick8 {
                    index,
                    reason: PickReason8::Startup,
                    estimate_bps,
                };
            }
            Some(current) => current,
        };
        let estimate = match estimate_bps {
            Some(estimate) if estimate.is_finite() && estimate > 0.0 => estimate,
            _ => {
                return VariantPick8 {
                    index: current,
                    reason: PickReason8::NoEstimate,
                    estimate_bps,
                }
            }
        };
        let usable = estimate * self.safety_factor;
        let position = eligible.iter().position(|i| *i == current).unwrap_or(0);
        let current_bandwidth = self.variants[current].bandwidth as f64;
        if usable < current_bandwidth && position > 0 {
            // Switch down to the highest eligible variant
            // the usable estimate sustains, or the lowest.
            let mut target = eligible[0];
            for index in &eligible {
                if (self.variants[*index].bandwidth as f64) <= usable {
                    target = *index;
                }
            }
            self.current = Some(target);
            self.up_streak_seen = 0;
            return VariantPick8 {
                index: target,
                reason: PickReason8::SwitchDown,
                estimate_bps,
            };
        }
        if position + 1 < eligible.len() {
            let next = eligible[position + 1];
            let next_bandwidth = self.variants[next].bandwidth as f64;
            if usable >= next_bandwidth * self.up_margin {
                self.up_streak_seen += 1;
                if self.up_streak_seen >= self.up_streak {
                    self.current = Some(next);
                    self.up_streak_seen = 0;
                    return VariantPick8 {
                        index: next,
                        reason: PickReason8::SwitchUp,
                        estimate_bps,
                    };
                }
            } else {
                self.up_streak_seen = 0;
            }
        }
        VariantPick8 {
            index: current,
            reason: PickReason8::Hold,
            estimate_bps,
        }
    }
}

// ----------------------------------------------------------------
// MP4 edit list (elst) time mapping
// ----------------------------------------------------------------

/// One edit-list entry. `segment_duration` is in movie
/// timescale units; `media_time` is in media timescale
/// units, or -1 for an empty edit (a gap). The rate is
/// `rate_integer + rate_fraction / 65536`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EditEntry8 {
    pub segment_duration: u64,
    pub media_time: i64,
    pub rate_integer: i16,
    pub rate_fraction: i16,
}

impl EditEntry8 {
    pub fn rate(&self) -> f64 {
        self.rate_integer as f64 + self.rate_fraction as f64 / 65536.0
    }

    pub fn is_empty_edit(&self) -> bool {
        self.media_time == -1
    }
}

/// Convert a time value between timescales with rounding to
/// the nearest unit (half away from zero).
pub fn convert_time8(value: i64, from_timescale: u32, to_timescale: u32) -> Round8Result<i64> {
    if from_timescale == 0 || to_timescale == 0 {
        return Err(Round8Error::InvalidEditList(
            "timescales must be positive".to_string(),
        ));
    }
    let numerator = value as i128 * to_timescale as i128;
    let denominator = from_timescale as i128;
    let rounded = if numerator >= 0 {
        (numerator + denominator / 2) / denominator
    } else {
        (numerator - denominator / 2) / denominator
    };
    Ok(rounded as i64)
}

/// A validated edit list mapping movie time to media time.
#[derive(Debug, Clone, PartialEq)]
pub struct EditList8 {
    pub entries: Vec<EditEntry8>,
    pub movie_timescale: u32,
    pub media_timescale: u32,
}

impl EditList8 {
    /// Validate: timescales positive, every segment has a
    /// positive duration, empty edits carry rate 0, media
    /// times are -1 or non-negative, and rates are
    /// non-negative (reverse playback is refused).
    pub fn new8(
        entries: Vec<EditEntry8>,
        movie_timescale: u32,
        media_timescale: u32,
    ) -> Round8Result<EditList8> {
        if movie_timescale == 0 || media_timescale == 0 {
            return Err(Round8Error::InvalidEditList(
                "timescales must be positive".to_string(),
            ));
        }
        if entries.is_empty() {
            return Err(Round8Error::InvalidEditList(
                "edit list is empty".to_string(),
            ));
        }
        for entry in &entries {
            if entry.segment_duration == 0 {
                return Err(Round8Error::InvalidEditList(
                    "segment duration must be positive".to_string(),
                ));
            }
            if entry.media_time < -1 {
                return Err(Round8Error::InvalidEditList(format!(
                    "media time {} is below -1",
                    entry.media_time
                )));
            }
            if entry.is_empty_edit() && entry.rate() != 0.0 {
                return Err(Round8Error::InvalidEditList(
                    "empty edit must carry rate 0".to_string(),
                ));
            }
            if !entry.is_empty_edit() && entry.rate() <= 0.0 {
                return Err(Round8Error::InvalidEditList(
                    "non-empty edit rate must be positive".to_string(),
                ));
            }
        }
        Ok(EditList8 {
            entries,
            movie_timescale,
            media_timescale,
        })
    }

    /// Total movie duration in movie timescale units.
    pub fn movie_duration8(&self) -> u64 {
        self.entries.iter().map(|e| e.segment_duration).sum()
    }

    /// Movie duration in seconds.
    pub fn movie_seconds8(&self) -> f64 {
        self.movie_duration8() as f64 / self.movie_timescale as f64
    }

    /// Map a movie time (movie timescale units) to media
    /// time (media timescale units). Returns `None` inside
    /// an empty edit or past the end of the movie.
    pub fn media_time_at8(&self, movie_time: u64) -> Option<i64> {
        let mut cursor = 0u64;
        for entry in &self.entries {
            let end = cursor + entry.segment_duration;
            if movie_time < end {
                if entry.is_empty_edit() {
                    return None;
                }
                let into_segment = (movie_time - cursor) as f64;
                let media_offset =
                    into_segment * entry.rate() * self.media_timescale as f64
                        / self.movie_timescale as f64;
                return Some(entry.media_time + media_offset.round() as i64);
            }
            cursor = end;
        }
        None
    }

    /// Map a media time back to the earliest movie time
    /// that presents it, or `None` when the media time is
    /// never presented (outside every segment's span).
    pub fn movie_time_at8(&self, media_time: i64) -> Option<u64> {
        let mut cursor = 0u64;
        for entry in &self.entries {
            if !entry.is_empty_edit() {
                let span_media = entry.segment_duration as f64 * entry.rate()
                    * self.media_timescale as f64
                    / self.movie_timescale as f64;
                let start = entry.media_time;
                let end = start + span_media.round() as i64;
                if media_time >= start && media_time < end {
                    let into = (media_time - start) as f64;
                    let movie_offset = into / entry.rate() * self.movie_timescale as f64
                        / self.media_timescale as f64;
                    return Some(cursor + movie_offset.round() as u64);
                }
            }
            cursor += entry.segment_duration;
        }
        None
    }

    /// The media-time spans the edit list presents, in
    /// movie order: (media start, media end) pairs. Empty
    /// edits contribute nothing.
    pub fn presented_spans8(&self) -> Vec<(i64, i64)> {
        let mut spans = Vec::new();
        for entry in &self.entries {
            if entry.is_empty_edit() {
                continue;
            }
            let span = entry.segment_duration as f64 * entry.rate()
                * self.media_timescale as f64
                / self.movie_timescale as f64;
            spans.push((entry.media_time, entry.media_time + span.round() as i64));
        }
        spans
    }
}

// ----------------------------------------------------------------
// Chapters from timed metadata
// ----------------------------------------------------------------

/// One chapter marker.
#[derive(Debug, Clone, PartialEq)]
pub struct Chapter8 {
    pub start: f64,
    /// End time: the next chapter's start, or the asset
    /// duration for the last chapter.
    pub end: f64,
    pub title: String,
    pub locale: String,
}

impl Chapter8 {
    pub fn duration(&self) -> f64 {
        self.end - self.start
    }
}

/// Identifiers that mark a chapter title in timed
/// metadata: QuickTime chapter titles and the common
/// `title` keys.
fn is_chapter_identifier(identifier: &str) -> bool {
    let lower = identifier.to_ascii_lowercase();
    lower.contains("chapter") || lower.ends_with("/title") || lower == "title"
}

/// Extract chapters from timed metadata groups. Each group
/// holding a chapter-title entry starts a chapter at the
/// group's start time; chapter ends chain to the next
/// start, and the last chapter ends at `asset_duration`.
/// Groups at the same start keep the last title seen.
/// A chapter list with no markers is empty.
pub fn extract_chapters8(
    groups: &[MetadataGroup7],
    asset_duration: f64,
) -> Round8Result<Vec<Chapter8>> {
    if !asset_duration.is_finite() || asset_duration <= 0.0 {
        return Err(Round8Error::InvalidChapters(
            "asset duration must be positive".to_string(),
        ));
    }
    let mut markers: Vec<(f64, String, String)> = Vec::new();
    for group in groups {
        for entry in &group.entries {
            if is_chapter_identifier(&entry.identifier) {
                if let MetadataValue7::Text(title) = &entry.value {
                    let start = group.range.start;
                    if !start.is_finite() || start < 0.0 {
                        return Err(Round8Error::InvalidChapters(format!(
                            "chapter start {start} is invalid"
                        )));
                    }
                    markers.push((start, title.clone(), entry.locale.clone()));
                }
            }
        }
    }
    markers.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    // Same-start markers: keep the last.
    let mut deduped: Vec<(f64, String, String)> = Vec::new();
    for marker in markers {
        if let Some(last) = deduped.last_mut() {
            if (last.0 - marker.0).abs() < 1e-9 {
                *last = marker;
                continue;
            }
        }
        deduped.push(marker);
    }
    let mut chapters = Vec::new();
    for (i, (start, title, locale)) in deduped.iter().enumerate() {
        let end = if i + 1 < deduped.len() {
            deduped[i + 1].0
        } else {
            asset_duration
        };
        if end <= *start {
            continue;
        }
        chapters.push(Chapter8 {
            start: *start,
            end,
            title: title.clone(),
            locale: locale.clone(),
        });
    }
    Ok(chapters)
}

/// The chapter covering time `t`, if any.
pub fn chapter_at8<'a>(chapters: &'a [Chapter8], t: f64) -> Option<&'a Chapter8> {
    chapters
        .iter()
        .find(|chapter| t >= chapter.start && t < chapter.end)
}

/// The index of the chapter covering `t`, for skip-to-
/// chapter controls.
pub fn chapter_index_at8(chapters: &[Chapter8], t: f64) -> Option<usize> {
    chapters
        .iter()
        .position(|chapter| t >= chapter.start && t < chapter.end)
}

// ----------------------------------------------------------------
// Audio session interruption policy
// ----------------------------------------------------------------

/// Category options that shape interruption behavior.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionOptions8 {
    pub mix_with_others: bool,
    pub duck_others: bool,
    pub interrupt_spoken_audio: bool,
}

/// What the player should do about an interruption.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum InterruptionAction8 {
    /// Keep playing at full volume.
    Continue,
    /// Keep playing at a reduced volume factor.
    Duck(f32),
    /// Pause playback.
    Pause,
    /// Resume playback after the interruption ends.
    Resume,
    /// Stay paused after the interruption ends.
    StayPaused,
}

/// Interruption policy state machine. An interruption that
/// begins pauses playback unless the session mixes with
/// others, in which case playback ducks when ducking is
/// enabled. When the interruption ends, playback resumes
/// only if it was playing when the interruption began and
/// the system says resuming is appropriate.
#[derive(Debug, Clone, PartialEq)]
pub struct InterruptionPolicy8 {
    pub options: SessionOptions8,
    /// Volume factor applied while ducked.
    pub duck_factor: f32,
    playing: bool,
    interrupted: bool,
    was_playing: bool,
    /// Actions taken, in order.
    pub journal: Vec<InterruptionAction8>,
}

impl InterruptionPolicy8 {
    pub fn new8(options: SessionOptions8) -> Round8Result<InterruptionPolicy8> {
        if options.mix_with_others && options.interrupt_spoken_audio {
            return Err(Round8Error::InvalidInterruption(
                "mixWithOthers and interruptSpokenAudioAndMixWithOthers conflict".to_string(),
            ));
        }
        Ok(InterruptionPolicy8 {
            options,
            duck_factor: 0.2,
            playing: false,
            interrupted: false,
            was_playing: false,
            journal: Vec::new(),
        })
    }

    pub fn set_playing8(&mut self, playing: bool) {
        self.playing = playing;
    }

    pub fn is_playing8(&self) -> bool {
        self.playing
    }

    pub fn is_interrupted8(&self) -> bool {
        self.interrupted
    }

    /// Effective volume factor right now.
    pub fn volume_factor8(&self) -> f32 {
        if self.interrupted && self.options.mix_with_others && self.options.duck_others {
            self.duck_factor
        } else {
            1.0
        }
    }

    /// An interruption began (a call, an alarm, another
    /// app taking the session).
    pub fn interruption_began8(&mut self) -> InterruptionAction8 {
        self.was_playing = self.playing;
        self.interrupted = true;
        let action = if !self.playing {
            InterruptionAction8::Continue
        } else if self.options.mix_with_others {
            if self.options.duck_others {
                InterruptionAction8::Duck(self.duck_factor)
            } else {
                InterruptionAction8::Continue
            }
        } else {
            self.playing = false;
            InterruptionAction8::Pause
        };
        self.journal.push(action);
        action
    }

    /// The interruption ended. `should_resume` mirrors the
    /// system's shouldResume option.
    pub fn interruption_ended8(&mut self, should_resume: bool) -> InterruptionAction8 {
        self.interrupted = false;
        let action = if self.options.mix_with_others {
            if self.was_playing {
                InterruptionAction8::Continue
            } else {
                InterruptionAction8::StayPaused
            }
        } else if self.was_playing && should_resume {
            self.playing = true;
            InterruptionAction8::Resume
        } else {
            InterruptionAction8::StayPaused
        };
        self.was_playing = false;
        self.journal.push(action);
        action
    }

    /// A secondary-audio hint (another app started or
    /// stopped audio that should duck this one).
    pub fn secondary_hint8(&mut self, other_audio_began: bool) -> InterruptionAction8 {
        let action = if other_audio_began {
            if self.playing && self.options.duck_others {
                InterruptionAction8::Duck(self.duck_factor)
            } else {
                InterruptionAction8::Continue
            }
        } else {
            InterruptionAction8::Continue
        };
        self.journal.push(action);
        action
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::round6::TimeRange6;
    use crate::round7::MetadataEntry7;

    fn master() -> HlsMaster6 {
        let variant = |bandwidth: u64, w: u32, h: u32, codecs: &str| HlsVariant6 {
            bandwidth,
            average_bandwidth: None,
            resolution: Some((w, h)),
            codecs: codecs.to_string(),
            uri: format!("v{bandwidth}.m3u8"),
            audio_group: None,
            frame_rate: None,
        };
        HlsMaster6 {
            version: 6,
            variants: vec![
                variant(400_000, 640, 360, "avc1.4d401f,mp4a.40.2"),
                variant(1_000_000, 854, 480, "avc1.4d401f,mp4a.40.2"),
                variant(2_500_000, 1280, 720, "avc1.640028,mp4a.40.2"),
                variant(5_000_000, 1920, 1080, "hvc1.1.6.L120,mp4a.40.2"),
            ],
            audio: Vec::new(),
        }
    }

    #[test]
    fn estimator_tracks_throughput() {
        let mut estimator = BandwidthEstimator8::new8(0.5).unwrap();
        assert_eq!(estimator.estimate_bps8(), None);
        // 1 MB in 1 s = 8 Mbit/s.
        let rate = estimator.record_segment8(1_000_000, 1.0).unwrap();
        assert_eq!(rate, 8_000_000.0);
        let first_estimate = estimator.estimate_bps8().unwrap();
        assert!((first_estimate - 8_000_000.0).abs() < 1.0);
        // A slower segment pulls the estimate down but not
        // all the way.
        estimator.record_segment8(250_000, 1.0).unwrap();
        let estimate = estimator.estimate_bps8().unwrap();
        assert!(estimate < 8_000_000.0 && estimate > 2_000_000.0);
        assert_eq!(estimator.average_bps8(), Some(5_000_000.0));
        assert!(estimator.record_segment8(0, 1.0).is_err());
        assert!(BandwidthEstimator8::new8(0.0).is_err());
    }

    #[test]
    fn abr_starts_low_and_switches_with_hysteresis() {
        let mut selector = AbrSelector8::new8(&master()).unwrap();
        let first = selector.select8(None);
        assert_eq!(first.reason, PickReason8::Startup);
        assert_eq!(first.index, 0);
        // Plenty of bandwidth: three qualifying decisions
        // before the first switch up.
        let rich = Some(20_000_000.0);
        assert_eq!(selector.select8(rich).reason, PickReason8::Hold);
        assert_eq!(selector.select8(rich).reason, PickReason8::Hold);
        let up = selector.select8(rich);
        assert_eq!(up.reason, PickReason8::SwitchUp);
        assert_eq!(up.index, 1);
        // Bandwidth collapses: immediate switch down.
        let down = selector.select8(Some(300_000.0));
        assert_eq!(down.reason, PickReason8::SwitchDown);
        assert_eq!(down.index, 0);
        // No estimate holds position with its own reason.
        assert_eq!(selector.select8(None).reason, PickReason8::NoEstimate);
    }

    #[test]
    fn abr_respects_codec_and_resolution_caps() {
        let mut selector = AbrSelector8::new8(&master()).unwrap();
        selector.supported_codecs = vec!["avc1".to_string(), "mp4a".to_string()];
        selector.max_width = Some(1280);
        // The HEVC 1080p variant is out on both counts.
        assert_eq!(selector.eligible_indexes8(), vec![0, 1, 2]);
        selector.supported_codecs = vec!["vp09".to_string()];
        // Nothing eligible: fall back to the lowest variant.
        assert_eq!(selector.eligible_indexes8(), vec![0]);
    }

    fn edit_list() -> EditList8 {
        EditList8::new8(
            vec![
                // 2 s gap (empty edit) at movie timescale 1000.
                EditEntry8 {
                    segment_duration: 2000,
                    media_time: -1,
                    rate_integer: 0,
                    rate_fraction: 0,
                },
                // 10 s of media starting at media time 5000
                // (media timescale 1000), rate 1.
                EditEntry8 {
                    segment_duration: 10000,
                    media_time: 5000,
                    rate_integer: 1,
                    rate_fraction: 0,
                },
                // 5 s at double rate from media time 20000.
                EditEntry8 {
                    segment_duration: 5000,
                    media_time: 20000,
                    rate_integer: 2,
                    rate_fraction: 0,
                },
            ],
            1000,
            1000,
        )
        .unwrap()
    }

    #[test]
    fn edit_list_maps_times_both_ways() {
        let list = edit_list();
        assert_eq!(list.movie_duration8(), 17000);
        assert_eq!(list.movie_seconds8(), 17.0);
        // Inside the gap: nothing presents.
        assert_eq!(list.media_time_at8(1000), None);
        // 3 s into the movie is 1 s into the media segment.
        assert_eq!(list.media_time_at8(3000), Some(6000));
        // The double-rate segment: 1 s of movie covers 2 s
        // of media.
        assert_eq!(list.media_time_at8(13000), Some(22000));
        assert_eq!(list.media_time_at8(17000), None);
        // Inverse mapping.
        assert_eq!(list.movie_time_at8(6000), Some(3000));
        assert_eq!(list.movie_time_at8(22000), Some(13000));
        assert_eq!(list.movie_time_at8(16000), None);
        assert_eq!(
            list.presented_spans8(),
            vec![(5000, 15000), (20000, 30000)]
        );
    }

    #[test]
    fn edit_list_validation_and_timescale_conversion() {
        assert_eq!(convert_time8(1500, 1000, 600).unwrap(), 900);
        assert_eq!(convert_time8(1, 3, 2).unwrap(), 1);
        assert!(convert_time8(1, 0, 2).is_err());
        let bad = EditList8::new8(
            vec![EditEntry8 {
                segment_duration: 100,
                media_time: -1,
                rate_integer: 1,
                rate_fraction: 0,
            }],
            1000,
            1000,
        );
        assert!(bad.is_err());
        let reversed = EditList8::new8(
            vec![EditEntry8 {
                segment_duration: 100,
                media_time: 0,
                rate_integer: -1,
                rate_fraction: 0,
            }],
            1000,
            1000,
        );
        assert!(reversed.is_err());
    }

    fn chapter_group(start: f64, title: &str) -> MetadataGroup7 {
        MetadataGroup7 {
            range: TimeRange6 {
                start,
                duration: 0.1,
            },
            entries: vec![MetadataEntry7 {
                identifier: "com.apple.quicktime.chapter".to_string(),
                locale: "en".to_string(),
                value: MetadataValue7::Text(title.to_string()),
            }],
            sample_count: 1,
        }
    }

    #[test]
    fn chapters_extract_and_chain() {
        let groups = vec![
            chapter_group(30.0, "Middle"),
            chapter_group(0.0, "Intro"),
            chapter_group(90.0, "End"),
            chapter_group(30.0, "Middle (revised)"),
        ];
        let chapters = extract_chapters8(&groups, 120.0).unwrap();
        assert_eq!(chapters.len(), 3);
        assert_eq!(chapters[0].title, "Intro");
        assert_eq!(chapters[0].duration(), 30.0);
        assert_eq!(chapters[1].title, "Middle (revised)");
        assert_eq!(chapters[2].end, 120.0);
        assert_eq!(chapter_at8(&chapters, 45.0).unwrap().title, "Middle (revised)");
        assert_eq!(chapter_index_at8(&chapters, 119.0), Some(2));
        assert_eq!(chapter_index_at8(&chapters, 120.0), None);
        assert!(extract_chapters8(&groups, 0.0).is_err());
        assert!(extract_chapters8(&[], 60.0).unwrap().is_empty());
    }

    #[test]
    fn interruption_policy_pauses_and_resumes() {
        let mut policy = InterruptionPolicy8::new8(SessionOptions8 {
            mix_with_others: false,
            duck_others: false,
            interrupt_spoken_audio: false,
        })
        .unwrap();
        policy.set_playing8(true);
        assert_eq!(policy.interruption_began8(), InterruptionAction8::Pause);
        assert!(!policy.is_playing8());
        assert_eq!(policy.interruption_ended8(true), InterruptionAction8::Resume);
        assert!(policy.is_playing8());
        // Without shouldResume, playback stays paused.
        policy.interruption_began8();
        assert_eq!(
            policy.interruption_ended8(false),
            InterruptionAction8::StayPaused
        );
        assert!(!policy.is_playing8());
    }

    #[test]
    fn interruption_policy_ducks_when_mixing() {
        let mut policy = InterruptionPolicy8::new8(SessionOptions8 {
            mix_with_others: true,
            duck_others: true,
            interrupt_spoken_audio: false,
        })
        .unwrap();
        policy.set_playing8(true);
        assert_eq!(
            policy.interruption_began8(),
            InterruptionAction8::Duck(0.2)
        );
        assert!(policy.is_playing8());
        assert_eq!(policy.volume_factor8(), 0.2);
        assert_eq!(policy.interruption_ended8(true), InterruptionAction8::Continue);
        assert_eq!(policy.volume_factor8(), 1.0);
        assert_eq!(
            policy.secondary_hint8(true),
            InterruptionAction8::Duck(0.2)
        );
        assert!(InterruptionPolicy8::new8(SessionOptions8 {
            mix_with_others: true,
            duck_others: false,
            interrupt_spoken_audio: true,
        })
        .is_err());
    }
}
