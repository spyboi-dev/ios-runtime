//! Real audio output path. On this VM there is no audio device and
//! no sound is audible: the bridge drives the same state machine an
//! AAudio stream uses (created, started, stopped) and forwards PCM
//! to a sink. The file sink writes a 16-bit PCM WAV so tests can
//! verify sample count, duration, and peak amplitude. The AAudio
//! FFI itself lives in android-bridge and is used on Android.

use crate::audio_played::{AudioPath, AudioPlayedLog, AudioPlayedSummary};
use std::fmt;
use std::path::Path;

#[derive(Debug, PartialEq)]
pub enum AudioOutputError {
    Io(String),
    WrongState { expected: &'static str, actual: OutputState },
    InvalidSampleRate(u32),
    InvalidChannels(u16),
    EmptyBuffer,
}

impl fmt::Display for AudioOutputError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "audio io error: {e}"),
            Self::WrongState { expected, actual } => {
                write!(f, "audio output in state {actual:?}, expected {expected}")
            }
            Self::InvalidSampleRate(r) => write!(f, "invalid sample rate {r}"),
            Self::InvalidChannels(c) => write!(f, "invalid channel count {c}"),
            Self::EmptyBuffer => write!(f, "audio buffer is empty"),
        }
    }
}

impl std::error::Error for AudioOutputError {}

/// Generate a sine wave as interleaved i16 PCM. Amplitude is
/// 0.0..=1.0 of full scale.
pub fn sine_wave(
    frequency_hz: f64,
    sample_rate: u32,
    channels: u16,
    seconds: f64,
    amplitude: f32,
) -> Vec<i16> {
    let frames = (sample_rate as f64 * seconds).round() as usize;
    let amp = amplitude.clamp(0.0, 1.0) as f64 * i16::MAX as f64;
    let mut out = Vec::with_capacity(frames * channels as usize);
    for n in 0..frames {
        let t = n as f64 / sample_rate as f64;
        let v = (2.0 * std::f64::consts::PI * frequency_hz * t).sin() * amp;
        let sample = v.round() as i16;
        for _ in 0..channels {
            out.push(sample);
        }
    }
    out
}

/// Facts about a WAV file just written.
#[derive(Debug, Clone, PartialEq)]
pub struct WavInfo {
    pub sample_rate: u32,
    pub channels: u16,
    pub sample_count: usize,
    pub duration: f64,
    pub peak: i16,
}

/// Write 16-bit PCM samples to a WAV file and report what landed.
pub fn write_wav(
    path: &Path,
    samples: &[i16],
    sample_rate: u32,
    channels: u16,
) -> Result<WavInfo, AudioOutputError> {
    if sample_rate == 0 {
        return Err(AudioOutputError::InvalidSampleRate(sample_rate));
    }
    if channels == 0 {
        return Err(AudioOutputError::InvalidChannels(channels));
    }
    if samples.is_empty() {
        return Err(AudioOutputError::EmptyBuffer);
    }
    let data_bytes = (samples.len() * 2) as u32;
    let mut bytes = Vec::with_capacity(44 + data_bytes as usize);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36u32 + data_bytes).to_le_bytes());
    bytes.extend_from_slice(b"WAVE");
    bytes.extend_from_slice(b"fmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&channels.to_le_bytes());
    bytes.extend_from_slice(&sample_rate.to_le_bytes());
    bytes.extend_from_slice(&(sample_rate * channels as u32 * 2).to_le_bytes());
    bytes.extend_from_slice(&(channels * 2).to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_bytes.to_le_bytes());
    for s in samples {
        bytes.extend_from_slice(&s.to_le_bytes());
    }
    std::fs::write(path, &bytes).map_err(|e| AudioOutputError::Io(e.to_string()))?;
    let peak = samples.iter().map(|s| s.abs()).max().unwrap_or(0);
    Ok(WavInfo {
        sample_rate,
        channels,
        sample_count: samples.len(),
        duration: samples.len() as f64 / (sample_rate as f64 * channels as f64),
        peak,
    })
}

/// Anything that accepts PCM samples from the output bridge.
pub trait AudioSink {
    fn write(&mut self, samples: &[i16]) -> Result<(), AudioOutputError>;
    fn frames_written(&self) -> u64;
}

/// A sink that collects PCM in memory and writes it to a WAV file
/// on demand. This is the verification sink on hosts with no audio
/// device.
#[derive(Debug, Default)]
pub struct WavFileSink {
    samples: Vec<i16>,
    channels: u16,
}

impl WavFileSink {
    pub fn new(channels: u16) -> Self {
        Self {
            samples: Vec::new(),
            channels,
        }
    }

    pub fn samples(&self) -> &[i16] {
        &self.samples
    }

    pub fn finish_wav(
        &self,
        path: &Path,
        sample_rate: u32,
        channels: u16,
    ) -> Result<WavInfo, AudioOutputError> {
        write_wav(path, &self.samples, sample_rate, channels)
    }
}

impl AudioSink for WavFileSink {
    fn write(&mut self, samples: &[i16]) -> Result<(), AudioOutputError> {
        self.samples.extend_from_slice(samples);
        Ok(())
    }

    fn frames_written(&self) -> u64 {
        if self.channels == 0 {
            self.samples.len() as u64
        } else {
            (self.samples.len() / self.channels as usize) as u64
        }
    }
}

/// Output state, matching the AAudio stream lifecycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputState {
    Idle,
    Created,
    Started,
    Stopped,
}

/// Drives an audio sink through the create/start/stop state
/// machine. Samples only flow while started; any other order is a
/// typed error.
pub struct AudioOutputBridge<S: AudioSink> {
    played: AudioPlayedLog,
    sample_rate: u32,
    channels: u16,
    state: OutputState,
    sink: S,
}

impl<S: AudioSink> AudioOutputBridge<S> {
    pub fn new(
        sample_rate: u32,
        channels: u16,
        sink: S,
    ) -> Result<Self, AudioOutputError> {
        if sample_rate == 0 {
            return Err(AudioOutputError::InvalidSampleRate(sample_rate));
        }
        if channels == 0 {
            return Err(AudioOutputError::InvalidChannels(channels));
        }
        Ok(Self {
            played: AudioPlayedLog::new(),
            sample_rate,
            channels,
            state: OutputState::Idle,
            sink,
        })
    }

    pub fn state(&self) -> OutputState {
        self.state
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn channels(&self) -> u16 {
        self.channels
    }

    pub fn create(&mut self) -> Result<(), AudioOutputError> {
        if self.state != OutputState::Idle {
            return Err(AudioOutputError::WrongState {
                expected: "idle",
                actual: self.state,
            });
        }
        self.state = OutputState::Created;
        Ok(())
    }

    pub fn start(&mut self) -> Result<(), AudioOutputError> {
        if self.state != OutputState::Created {
            return Err(AudioOutputError::WrongState {
                expected: "created",
                actual: self.state,
            });
        }
        self.state = OutputState::Started;
        Ok(())
    }

    pub fn write_samples(&mut self, samples: &[i16]) -> Result<(), AudioOutputError> {
        if self.state != OutputState::Started {
            return Err(AudioOutputError::WrongState {
                expected: "started",
                actual: self.state,
            });
        }
        self.sink.write(samples)?;
        self.played.record(AudioPath::GuestPcm, samples);
        Ok(())
    }

    /// Audio-played summary for PCM slices written through
    /// this bridge. The first call starts recording; later
    /// calls drain new slices into running totals.
    pub fn played_summary(&mut self, route: &str, volume: f32) -> AudioPlayedSummary {
        self.played.summary(route, volume)
    }

    pub fn stop(&mut self) -> Result<(), AudioOutputError> {
        if self.state != OutputState::Started {
            return Err(AudioOutputError::WrongState {
                expected: "started",
                actual: self.state,
            });
        }
        self.state = OutputState::Stopped;
        Ok(())
    }

    pub fn frames_written(&self) -> u64 {
        self.sink.frames_written()
    }

    pub fn into_sink(self) -> S {
        self.sink
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sine_wave_has_right_count_and_peak() {
        let samples = sine_wave(440.0, 44100, 1, 1.0, 0.8);
        assert_eq!(samples.len(), 44100);
        assert_eq!(samples[0], 0);
        let peak = samples.iter().map(|s| s.abs()).max().unwrap();
        assert!(peak > 20000 && peak <= 26214);
        assert!(samples[25] > 20000);
        let stereo = sine_wave(440.0, 44100, 2, 0.5, 0.5);
        assert_eq!(stereo.len(), 44100);
        assert_eq!(stereo[0], stereo[1]);
    }

    #[test]
    fn wav_round_trip_reports_duration_and_peak() {
        let samples = sine_wave(440.0, 44100, 1, 0.25, 0.8);
        let path = std::env::temp_dir().join("ios-runtime-m12-test.wav");
        let info = write_wav(&path, &samples, 44100, 1).unwrap();
        assert_eq!(info.sample_count, 11025);
        assert!((info.duration - 0.25).abs() < 1e-9);
        assert!(info.peak > 20000);
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(&bytes[8..12], b"WAVE");
        assert_eq!(&bytes[12..16], b"fmt ");
        assert_eq!(&bytes[36..40], b"data");
        let data_len = u32::from_le_bytes(bytes[40..44].try_into().unwrap());
        assert_eq!(data_len as usize, samples.len() * 2);
        let mut back = Vec::with_capacity(samples.len());
        for chunk in bytes[44..].chunks_exact(2) {
            back.push(i16::from_le_bytes([chunk[0], chunk[1]]));
        }
        assert_eq!(back, samples);
        assert!(write_wav(&path, &[], 44100, 1).is_err());
        assert!(write_wav(&path, &samples, 0, 1).is_err());
        assert!(write_wav(&path, &samples, 44100, 0).is_err());
    }

    #[test]
    fn bridge_state_machine_enforces_order() {
        let mut bridge = AudioOutputBridge::new(44100, 1, WavFileSink::new(1)).unwrap();
        assert_eq!(bridge.state(), OutputState::Idle);
        assert!(bridge.start().is_err());
        assert!(bridge.write_samples(&[1, 2, 3]).is_err());
        assert!(bridge.stop().is_err());
        bridge.create().unwrap();
        assert_eq!(bridge.state(), OutputState::Created);
        assert!(bridge.create().is_err());
        bridge.start().unwrap();
        assert_eq!(bridge.state(), OutputState::Started);
        bridge.write_samples(&[100, -100, 100, -100]).unwrap();
        assert_eq!(bridge.frames_written(), 4);
        bridge.stop().unwrap();
        assert_eq!(bridge.state(), OutputState::Stopped);
        assert!(bridge.write_samples(&[1]).is_err());
        let path = std::env::temp_dir().join("ios-runtime-m12-bridge.wav");
        let info = bridge
            .into_sink()
            .finish_wav(&path, 44100, 1)
            .unwrap();
        assert_eq!(info.sample_count, 4);
        assert!(info.peak >= 100);
    }

    #[test]
    fn bridge_rejects_bad_format() {
        assert!(AudioOutputBridge::new(0, 1, WavFileSink::new(1)).is_err());
        assert!(AudioOutputBridge::new(44100, 0, WavFileSink::new(0)).is_err());
    }
}
