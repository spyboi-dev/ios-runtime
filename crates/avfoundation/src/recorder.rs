//! `AVAudioRecorder`: mock recording to a WAV file.
//!
//! Milestone 39. Recording is caller-driven, like playback: the
//! clock only moves through `advance`, and samples arrive through
//! `feed_samples` (the stand-in for the microphone) or as silence
//! from `advance`. `stop` finalizes; `write_wav` writes the
//! captured PCM through the same writer the output bridge uses,
//! so the file is a real WAV with the recorded duration. No
//! microphone is opened on this VM.

use crate::audio_output::{write_wav, AudioOutputError, WavInfo};
use crate::AVError;
use std::path::Path;

/// Recorder settings: format and destination.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecorderSettings {
    pub sample_rate: u32,
    pub channels: u16,
    /// Destination path, e.g. `Documents/recording.wav`.
    pub url: String,
}

impl Default for RecorderSettings {
    fn default() -> Self {
        Self {
            sample_rate: 44100,
            channels: 1,
            url: "Documents/recording.wav".to_string(),
        }
    }
}

/// A recorder over an in-memory PCM buffer. `record` starts it,
/// `advance` appends silence for the elapsed time, `feed_samples`
/// appends microphone samples, `stop` ends it.
#[derive(Debug, Clone)]
pub struct AVAudioRecorder {
    settings: RecorderSettings,
    recording: bool,
    paused: bool,
    samples: Vec<i16>,
}

impl AVAudioRecorder {
    pub fn new(settings: RecorderSettings) -> Result<Self, AVError> {
        if settings.sample_rate == 0 {
            return Err(AVError::InvalidSampleRate(settings.sample_rate));
        }
        if settings.channels == 0 {
            return Err(AVError::InvalidChannels(settings.channels));
        }
        Ok(Self {
            settings,
            recording: false,
            paused: false,
            samples: Vec::new(),
        })
    }

    pub fn settings(&self) -> &RecorderSettings {
        &self.settings
    }

    pub fn url(&self) -> &str {
        &self.settings.url
    }

    pub fn is_recording(&self) -> bool {
        self.recording && !self.paused
    }

    pub fn is_paused(&self) -> bool {
        self.paused
    }

    /// Starts recording. Returns false when already recording.
    pub fn record(&mut self) -> bool {
        if self.recording {
            return false;
        }
        self.recording = true;
        self.paused = false;
        true
    }

    pub fn pause(&mut self) {
        if self.recording {
            self.paused = true;
        }
    }

    pub fn resume(&mut self) {
        self.paused = false;
    }

    pub fn stop(&mut self) {
        self.recording = false;
        self.paused = false;
    }

    /// Recorded time, from the captured sample count.
    pub fn current_time(&self) -> f64 {
        self.samples.len() as f64
            / (self.settings.sample_rate as f64 * self.settings.channels as f64)
    }

    pub fn sample_count(&self) -> usize {
        self.samples.len()
    }

    pub fn samples(&self) -> &[i16] {
        &self.samples
    }

    /// Append microphone samples. Ignored while not recording.
    pub fn feed_samples(&mut self, samples: &[i16]) {
        if self.is_recording() {
            self.samples.extend_from_slice(samples);
        }
    }

    /// Move the clock while recording, appending silence for the
    /// elapsed time. Ignored while paused or stopped.
    pub fn advance(&mut self, seconds: f64) {
        if !self.is_recording() || seconds <= 0.0 {
            return;
        }
        let frames =
            (seconds * self.settings.sample_rate as f64).round() as usize;
        let total = frames * self.settings.channels as usize;
        self.samples.resize(self.samples.len() + total, 0);
    }

    /// Peak level in dBFS: 0.0 at full scale, -160.0 for silence.
    pub fn peak_power(&self) -> f32 {
        let peak = self.samples.iter().map(|s| s.abs()).max().unwrap_or(0);
        if peak == 0 {
            return -160.0;
        }
        20.0 * (peak as f32 / 32768.0).log10()
    }

    /// Write the captured PCM to a WAV file.
    pub fn write_wav(&self, path: &Path) -> Result<WavInfo, AudioOutputError> {
        write_wav(
            path,
            &self.samples,
            self.settings.sample_rate,
            self.settings.channels,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings() -> RecorderSettings {
        RecorderSettings::default()
    }

    #[test]
    fn recorder_rejects_bad_settings() {
        assert!(matches!(
            AVAudioRecorder::new(RecorderSettings {
                sample_rate: 0,
                ..settings()
            }),
            Err(AVError::InvalidSampleRate(0))
        ));
        assert!(matches!(
            AVAudioRecorder::new(RecorderSettings {
                channels: 0,
                ..settings()
            }),
            Err(AVError::InvalidChannels(0))
        ));
    }

    #[test]
    fn record_advance_stop_tracks_time() {
        let mut rec = AVAudioRecorder::new(settings()).unwrap();
        assert!(!rec.is_recording());
        rec.feed_samples(&[1000; 100]);
        assert_eq!(rec.sample_count(), 0);
        assert!(rec.record());
        assert!(!rec.record());
        rec.advance(2.0);
        assert_eq!(rec.current_time(), 2.0);
        assert_eq!(rec.sample_count(), 88200);
        rec.feed_samples(&[1000; 4410]);
        assert_eq!(rec.sample_count(), 88200 + 4410);
        rec.pause();
        rec.advance(1.0);
        assert_eq!(rec.sample_count(), 88200 + 4410);
        rec.resume();
        rec.advance(1.0);
        assert_eq!(rec.current_time(), 3.1);
        rec.stop();
        assert!(!rec.is_recording());
        assert_eq!(rec.current_time(), 3.1);
    }

    #[test]
    fn peak_power_is_silent_then_loud() {
        let mut rec = AVAudioRecorder::new(settings()).unwrap();
        assert_eq!(rec.peak_power(), -160.0);
        rec.record();
        rec.advance(1.0);
        assert_eq!(rec.peak_power(), -160.0);
        rec.feed_samples(&[16384]);
        assert!((rec.peak_power() - -6.02).abs() < 0.01);
    }

    #[test]
    fn write_wav_round_trips_the_recording() {
        let dir = std::env::temp_dir().join("ios-runtime-m39-recorder");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("rec.wav");
        let mut rec = AVAudioRecorder::new(settings()).unwrap();
        rec.record();
        rec.advance(1.0);
        rec.feed_samples(&[1000; 4410]);
        rec.stop();
        let info = rec.write_wav(&path).unwrap();
        assert_eq!(info.sample_count, 44100 + 4410);
        assert!((info.duration - 1.1).abs() < 1e-9);
        assert_eq!(info.peak, 1000);
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(&bytes[8..12], b"WAVE");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
