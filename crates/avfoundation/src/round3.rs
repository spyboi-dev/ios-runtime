//! Round 3 additions (Milestone 68): playback round 3 (a
//! playback session with an event log and end detection over
//! the real AVPlayer), capture round 3 (a capture session with
//! registered inputs and deterministic synthetic frames), audio
//! round 3 (peak and RMS metering, mixing, fades, peak
//! normalization over real samples), and export round 3
//! (presets, size estimates, segmented export progress). No
//! audible sound is produced; capture frames are synthetic
//! checksums, not camera output.

use crate::{AVAsset, AVPlayer, AVPlayerItem};

#[derive(Debug, Clone, PartialEq)]
pub enum Round3Error {
    InvalidSession(String),
    DuplicateInput(u32),
    NotRunning,
    InvalidExport(String),
}

pub type Round3Result<T> = Result<T, Round3Error>;

// ---------- playback round 3 ----------

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PlaybackEvent {
    Started,
    Paused,
    Seeked(f64),
    RateChanged(f32),
    Ended,
}

/// An AVPlayer wrapped with an event log. Play, pause, seek,
/// and rate changes record events only on real transitions;
/// reaching the end records `Ended` exactly once until the
/// session restarts or seeks back.
#[derive(Debug, Clone)]
pub struct PlaybackSession {
    player: AVPlayer,
    duration: f64,
    events: Vec<PlaybackEvent>,
    ended: bool,
}

impl PlaybackSession {
    pub fn new(asset: AVAsset) -> Self {
        let duration = asset.duration;
        Self {
            player: AVPlayer::new(AVPlayerItem::new(asset)),
            duration,
            events: Vec::new(),
            ended: false,
        }
    }

    pub fn duration(&self) -> f64 {
        self.duration
    }

    pub fn current_time(&self) -> f64 {
        self.player.current_time()
    }

    pub fn is_playing(&self) -> bool {
        self.player.is_playing()
    }

    pub fn has_ended(&self) -> bool {
        self.ended
    }

    pub fn events(&self) -> &[PlaybackEvent] {
        &self.events
    }

    /// Position as a fraction of the duration (0 when the
    /// duration is 0).
    pub fn progress(&self) -> f64 {
        if self.duration <= 0.0 {
            0.0
        } else {
            (self.current_time() / self.duration).clamp(0.0, 1.0)
        }
    }

    pub fn play(&mut self) -> Round3Result<()> {
        if self.ended {
            return Err(Round3Error::InvalidSession(
                "session has ended; restart or seek back first".to_string(),
            ));
        }
        let was_playing = self.player.is_playing();
        self.player
            .play()
            .map_err(|e| Round3Error::InvalidSession(format!("{e:?}")))?;
        if !was_playing {
            self.events.push(PlaybackEvent::Started);
        }
        Ok(())
    }

    pub fn pause(&mut self) {
        if self.player.is_playing() {
            self.player.pause();
            self.events.push(PlaybackEvent::Paused);
        }
    }

    /// Seek, clamped to the asset. Seeking back from the end
    /// clears the ended state.
    pub fn seek(&mut self, time: f64) {
        self.player.seek(time);
        let at = self.current_time();
        if at < self.duration {
            self.ended = false;
        }
        self.events.push(PlaybackEvent::Seeked(at));
    }

    pub fn set_rate(&mut self, rate: f32) -> Round3Result<()> {
        self.player
            .set_rate(rate)
            .map_err(|e| Round3Error::InvalidSession(format!("{e:?}")))?;
        self.events.push(PlaybackEvent::RateChanged(rate.max(0.0)));
        Ok(())
    }

    /// Advance playback. When the position reaches the duration
    /// the session ends: `Ended` is recorded once.
    pub fn advance(&mut self, seconds: f64) {
        self.player.advance(seconds);
        if !self.ended && self.duration > 0.0 && self.current_time() >= self.duration {
            self.ended = true;
            self.events.push(PlaybackEvent::Ended);
        }
    }

    /// Back to the start, playing.
    pub fn restart(&mut self) -> Round3Result<()> {
        self.seek(0.0);
        self.play()
    }
}

// ---------- capture round 3 ----------

#[derive(Debug, Clone, PartialEq)]
pub struct CaptureInput {
    pub id: u32,
    pub kind: String,
}

/// One captured frame: dimensions plus a deterministic checksum
/// standing in for pixel data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaptureFrame {
    pub index: u64,
    pub width: u32,
    pub height: u32,
    pub checksum: u64,
}

/// A capture session with registered inputs. Frames are
/// synthetic: the checksum hashes the frame index and the input
/// set, so the same session always produces the same frames.
#[derive(Debug, Clone, Default)]
pub struct CaptureSession {
    inputs: Vec<CaptureInput>,
    running: bool,
    frames_captured: u64,
}

impl CaptureSession {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_input(&mut self, input: CaptureInput) -> Round3Result<()> {
        if self.inputs.iter().any(|i| i.id == input.id) {
            return Err(Round3Error::DuplicateInput(input.id));
        }
        self.inputs.push(input);
        Ok(())
    }

    pub fn input_count(&self) -> usize {
        self.inputs.len()
    }

    pub fn is_running(&self) -> bool {
        self.running
    }

    pub fn start(&mut self) -> Round3Result<()> {
        if self.inputs.is_empty() {
            return Err(Round3Error::InvalidSession(
                "a capture session needs at least one input".to_string(),
            ));
        }
        self.running = true;
        Ok(())
    }

    pub fn stop(&mut self) {
        self.running = false;
    }

    pub fn frames_captured(&self) -> u64 {
        self.frames_captured
    }

    /// Capture the next frame. Fails while stopped.
    pub fn capture_frame(&mut self) -> Round3Result<CaptureFrame> {
        if !self.running {
            return Err(Round3Error::NotRunning);
        }
        let index = self.frames_captured;
        let mut checksum = 0xcbf29ce484222325u64;
        let mut feed = |v: u64| {
            checksum ^= v;
            checksum = checksum.wrapping_mul(0x100000001b3);
        };
        feed(index);
        for input in &self.inputs {
            feed(input.id as u64);
        }
        self.frames_captured += 1;
        Ok(CaptureFrame {
            index,
            width: 640,
            height: 480,
            checksum,
        })
    }

    /// Frames per second over an elapsed interval.
    pub fn frame_rate(&self, elapsed_seconds: f64) -> f64 {
        if elapsed_seconds <= 0.0 {
            0.0
        } else {
            self.frames_captured as f64 / elapsed_seconds
        }
    }
}

// ---------- audio round 3 ----------

/// The quietest level the meters report, in dBFS.
pub const SILENCE_FLOOR_DB: f32 = -120.0;

/// Peak level in dBFS: 20*log10(max |x|). Silence and empty
/// input read the floor.
pub fn audio_peak_db(samples: &[f32]) -> f32 {
    let peak = samples.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    if peak <= 0.0 {
        SILENCE_FLOOR_DB
    } else {
        (20.0 * peak.log10()).max(SILENCE_FLOOR_DB)
    }
}

/// RMS level in dBFS: 20*log10(sqrt(mean(x^2))). Silence and
/// empty input read the floor.
pub fn audio_rms_db(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return SILENCE_FLOOR_DB;
    }
    let mean_square =
        samples.iter().map(|s| (*s as f64) * (*s as f64)).sum::<f64>() / samples.len() as f64;
    if mean_square <= 0.0 {
        SILENCE_FLOOR_DB
    } else {
        ((10.0 * mean_square.log10()) as f32).max(SILENCE_FLOOR_DB)
    }
}

/// Mix two buffers with per-buffer gains. The output is as long
/// as the longer input (missing samples count as silence) and
/// is hard-clipped to -1..=1.
pub fn mix_samples(a: &[f32], b: &[f32], gain_a: f32, gain_b: f32) -> Vec<f32> {
    let len = a.len().max(b.len());
    (0..len)
        .map(|i| {
            let sa = a.get(i).copied().unwrap_or(0.0) * gain_a;
            let sb = b.get(i).copied().unwrap_or(0.0) * gain_b;
            (sa + sb).clamp(-1.0, 1.0)
        })
        .collect()
}

/// Apply a linear fade-in over the first `fade_frames` samples.
/// A fade longer than the buffer covers the whole buffer.
pub fn fade_in(samples: &[f32], fade_frames: usize) -> Vec<f32> {
    samples
        .iter()
        .enumerate()
        .map(|(i, s)| {
            if i < fade_frames && fade_frames > 0 {
                s * (i as f32 / fade_frames as f32)
            } else {
                *s
            }
        })
        .collect()
}

/// Apply a linear fade-out over the last `fade_frames` samples.
pub fn fade_out(samples: &[f32], fade_frames: usize) -> Vec<f32> {
    let len = samples.len();
    samples
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let from_end = len - i;
            if from_end <= fade_frames && fade_frames > 0 {
                s * (from_end as f32 / fade_frames as f32)
            } else {
                *s
            }
        })
        .collect()
}

/// Scale the buffer so its peak lands on `target_db`. Silent
/// input comes back unchanged.
pub fn normalize_peak(samples: &[f32], target_db: f32) -> Vec<f32> {
    let peak = samples.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    if peak <= 0.0 {
        return samples.to_vec();
    }
    let target = 10f32.powf(target_db / 20.0);
    let scale = target / peak;
    samples.iter().map(|s| s * scale).collect()
}

// ---------- export round 3 ----------

#[derive(Debug, Clone, PartialEq)]
pub struct ExportPreset {
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub video_bitrate_bps: u64,
    pub audio_bitrate_bps: u64,
}

impl ExportPreset {
    pub fn hd1080() -> Self {
        Self {
            name: "1080p".to_string(),
            width: 1920,
            height: 1080,
            video_bitrate_bps: 8_000_000,
            audio_bitrate_bps: 192_000,
        }
    }

    pub fn hd720() -> Self {
        Self {
            name: "720p".to_string(),
            width: 1280,
            height: 720,
            video_bitrate_bps: 4_000_000,
            audio_bitrate_bps: 160_000,
        }
    }

    pub fn sd480() -> Self {
        Self {
            name: "480p".to_string(),
            width: 854,
            height: 480,
            video_bitrate_bps: 1_500_000,
            audio_bitrate_bps: 128_000,
        }
    }

    pub fn total_bitrate_bps(&self) -> u64 {
        self.video_bitrate_bps + self.audio_bitrate_bps
    }
}

/// An export split into fixed-length segments, with the output
/// size estimated from the preset bitrates.
#[derive(Debug, Clone, PartialEq)]
pub struct ExportPlan {
    pub duration: f64,
    pub preset: ExportPreset,
    pub segment_seconds: f64,
    pub segments: u32,
    pub estimated_bytes: u64,
}

pub fn plan_export(
    duration: f64,
    preset: ExportPreset,
    segment_seconds: f64,
) -> Round3Result<ExportPlan> {
    if duration <= 0.0 {
        return Err(Round3Error::InvalidExport(
            "duration must be positive".to_string(),
        ));
    }
    if segment_seconds <= 0.0 {
        return Err(Round3Error::InvalidExport(
            "segment length must be positive".to_string(),
        ));
    }
    let segments = (duration / segment_seconds).ceil() as u32;
    let estimated_bytes = (preset.total_bitrate_bps() as f64 / 8.0 * duration) as u64;
    Ok(ExportPlan {
        duration,
        preset,
        segment_seconds,
        segments: segments.max(1),
        estimated_bytes,
    })
}

/// Segment-by-segment export progress with an ETA from the
/// average segment time so far.
#[derive(Debug, Clone)]
pub struct ExportProgress {
    plan: ExportPlan,
    segments_done: u32,
    elapsed: f64,
}

impl ExportProgress {
    pub fn new(plan: ExportPlan) -> Self {
        Self {
            plan,
            segments_done: 0,
            elapsed: 0.0,
        }
    }

    pub fn plan(&self) -> &ExportPlan {
        &self.plan
    }

    pub fn segments_done(&self) -> u32 {
        self.segments_done
    }

    /// Mark one segment finished after `took_seconds` of work.
    /// Completing past the last segment is a no-op.
    pub fn complete_segment(&mut self, took_seconds: f64) {
        if self.segments_done < self.plan.segments {
            self.segments_done += 1;
            self.elapsed += took_seconds.max(0.0);
        }
    }

    pub fn fraction(&self) -> f64 {
        self.segments_done as f64 / self.plan.segments.max(1) as f64
    }

    pub fn is_complete(&self) -> bool {
        self.segments_done >= self.plan.segments
    }

    /// Seconds remaining at the average pace so far. `None`
    /// before the first segment completes.
    pub fn eta_seconds(&self) -> Option<f64> {
        if self.segments_done == 0 {
            return None;
        }
        let per_segment = self.elapsed / self.segments_done as f64;
        Some(per_segment * (self.plan.segments - self.segments_done) as f64)
    }

    /// Estimated bytes written so far, proportional to the
    /// completed fraction.
    pub fn bytes_written(&self) -> u64 {
        (self.plan.estimated_bytes as f64 * self.fraction()) as u64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(duration: f64) -> PlaybackSession {
        PlaybackSession::new(AVAsset::new(duration, Vec::new()))
    }

    #[test]
    fn playback_session_logs_transitions_and_ends_once() {
        let mut s = session(2.0);
        s.play().unwrap();
        s.play().unwrap(); // already playing: no second Started
        s.advance(1.0);
        assert_eq!(s.progress(), 0.5);
        assert!(!s.has_ended());
        s.pause();
        s.advance(5.0); // paused: no movement
        assert_eq!(s.current_time(), 1.0);
        s.play().unwrap();
        s.advance(5.0);
        assert!(s.has_ended());
        assert_eq!(s.progress(), 1.0);
        s.advance(5.0); // Ended fires once
        let ended_count = s
            .events()
            .iter()
            .filter(|e| **e == PlaybackEvent::Ended)
            .count();
        assert_eq!(ended_count, 1);
        assert_eq!(
            s.events(),
            &[
                PlaybackEvent::Started,
                PlaybackEvent::Paused,
                PlaybackEvent::Started,
                PlaybackEvent::Ended,
            ]
        );
        // Playing an ended session is an error; restart works.
        assert!(s.play().is_err());
        s.restart().unwrap();
        assert!(!s.has_ended());
        assert!(s.is_playing());
    }

    #[test]
    fn playback_seek_clamps_and_clears_ended() {
        let mut s = session(4.0);
        s.seek(99.0);
        assert_eq!(s.current_time(), 4.0);
        s.seek(1.0);
        assert_eq!(s.current_time(), 1.0);
        assert_eq!(s.events().last(), Some(&PlaybackEvent::Seeked(1.0)));
    }

    #[test]
    fn capture_session_requires_inputs_and_running() {
        let mut capture = CaptureSession::new();
        assert!(capture.start().is_err());
        capture
            .add_input(CaptureInput {
                id: 1,
                kind: "video".to_string(),
            })
            .unwrap();
        assert!(matches!(
            capture.add_input(CaptureInput {
                id: 1,
                kind: "video".to_string()
            }),
            Err(Round3Error::DuplicateInput(1))
        ));
        assert!(matches!(capture.capture_frame(), Err(Round3Error::NotRunning)));
        capture.start().unwrap();
        let f0 = capture.capture_frame().unwrap();
        let f1 = capture.capture_frame().unwrap();
        assert_eq!((f0.index, f1.index), (0, 1));
        assert_ne!(f0.checksum, f1.checksum);
        assert_eq!(capture.frames_captured(), 2);
        assert_eq!(capture.frame_rate(1.0), 2.0);
        capture.stop();
        assert!(capture.capture_frame().is_err());
    }

    #[test]
    fn audio_meters_read_exact_levels() {
        assert_eq!(audio_peak_db(&[1.0, -0.5]), 0.0);
        assert_eq!(audio_peak_db(&[]), SILENCE_FLOOR_DB);
        assert_eq!(audio_peak_db(&[0.0, 0.0]), SILENCE_FLOOR_DB);
        // Constant 0.5: peak and RMS both -6.02 dB.
        let constant = vec![0.5f32; 100];
        assert!((audio_peak_db(&constant) - (-6.0206)).abs() < 0.01);
        assert!((audio_rms_db(&constant) - (-6.0206)).abs() < 0.01);
        // Full-scale square wave: RMS 0 dB.
        assert_eq!(audio_rms_db(&[1.0, -1.0, 1.0, -1.0]), 0.0);
    }

    #[test]
    fn audio_mix_fades_and_normalize() {
        let mixed = mix_samples(&[0.8, 0.1], &[0.8], 1.0, 1.0);
        assert_eq!(mixed, vec![1.0, 0.1]); // clipped, padded
        let faded = fade_in(&[1.0, 1.0, 1.0, 1.0], 4);
        assert_eq!(faded, vec![0.0, 0.25, 0.5, 0.75]);
        let faded_out = fade_out(&[1.0, 1.0, 1.0, 1.0], 4);
        assert_eq!(faded_out, vec![1.0, 0.75, 0.5, 0.25]);
        let normalized = normalize_peak(&[0.25, -0.5], 0.0);
        assert_eq!(normalized, vec![0.5, -1.0]);
        assert_eq!(normalize_peak(&[0.0], 0.0), vec![0.0]);
    }

    #[test]
    fn export_plan_and_progress_math() {
        // 720p: (4,000,000 + 160,000) / 8 * 60 = 31,200,000 bytes.
        let plan = plan_export(60.0, ExportPreset::hd720(), 10.0).unwrap();
        assert_eq!(plan.segments, 6);
        assert_eq!(plan.estimated_bytes, 31_200_000);
        assert!(plan_export(0.0, ExportPreset::hd720(), 10.0).is_err());
        assert!(plan_export(60.0, ExportPreset::hd720(), 0.0).is_err());

        let mut progress = ExportProgress::new(plan);
        assert_eq!(progress.eta_seconds(), None);
        progress.complete_segment(2.0);
        progress.complete_segment(2.0);
        assert_eq!(progress.fraction(), 2.0 / 6.0);
        assert_eq!(progress.eta_seconds(), Some(8.0));
        assert_eq!(progress.bytes_written(), 10_400_000);
        assert!(!progress.is_complete());
        for _ in 0..4 {
            progress.complete_segment(2.0);
        }
        assert!(progress.is_complete());
        assert_eq!(progress.eta_seconds(), Some(0.0));
        // Completing past the end is a no-op.
        progress.complete_segment(2.0);
        assert_eq!(progress.segments_done(), 6);
    }
}
