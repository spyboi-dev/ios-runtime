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
    WrongState {
        expected: &'static str,
        actual: OutputState,
    },
    InvalidSampleRate(u32),
    InvalidChannels(u16),
    InvalidPeriodFrames(u32),
    InvalidHostTicksPerSecond(u64),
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
            Self::InvalidPeriodFrames(p) => write!(f, "invalid period frames {p}"),
            Self::InvalidHostTicksPerSecond(t) => {
                write!(f, "invalid host ticks per second {t}")
            }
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

/// Default IO period in frames (the CoreAudio default
/// buffer size) when a caller does not pick one.
pub const DEFAULT_PERIOD_FRAMES: u32 = 512;

/// Host-time source for the device clock. Host time is a
/// monotonic tick count (mach ticks on the guest side);
/// the device clock only needs the tick rate to convert
/// between host ticks and sample frames. avfoundation
/// cannot depend on the bridge that owns the session mach
/// clock, so the bridge injects it through this trait.
pub trait HostClock {
    /// Current host time in ticks. Must be monotonic
    /// non-decreasing; the device clock also guards
    /// against a backwards read.
    fn host_time(&self) -> u64;
    /// Host ticks per second (24,000,000 for the guest
    /// mach counter, 1,000,000,000 for nanoseconds).
    fn ticks_per_second(&self) -> u64;
}

/// Host clock backed by a closure, for wiring an external
/// tick source (or a fake in tests) into the device clock.
pub struct FnHostClock<F: Fn() -> u64> {
    read: F,
    ticks_per_second: u64,
}

impl<F: Fn() -> u64> FnHostClock<F> {
    pub fn new(read: F, ticks_per_second: u64) -> Self {
        Self {
            read,
            ticks_per_second,
        }
    }
}

impl<F: Fn() -> u64> HostClock for FnHostClock<F> {
    fn host_time(&self) -> u64 {
        (self.read)()
    }

    fn ticks_per_second(&self) -> u64 {
        self.ticks_per_second
    }
}

/// Standalone host clock: nanoseconds since construction
/// on a monotonic `Instant`. Used when no session mach
/// clock is injected (host-side tests, the WAV path).
#[derive(Debug)]
pub struct MonotonicHostClock {
    start: std::time::Instant,
}

impl MonotonicHostClock {
    pub fn new() -> Self {
        Self {
            start: std::time::Instant::now(),
        }
    }
}

impl Default for MonotonicHostClock {
    fn default() -> Self {
        Self::new()
    }
}

impl HostClock for MonotonicHostClock {
    fn host_time(&self) -> u64 {
        self.start.elapsed().as_nanos().min(u64::MAX as u128) as u64
    }

    fn ticks_per_second(&self) -> u64 {
        1_000_000_000
    }
}

/// A sample-time/host-time pair, the `AudioTimeStamp`
/// shape guest AudioUnit/AudioQueue timing calls read.
/// `period_index` counts IO periods since the anchor.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AudioTimeStamp {
    /// Sample time in frames (fractional for the current
    /// time, an exact period boundary for a zero
    /// timestamp).
    pub sample_time: f64,
    /// Host time in ticks, from the same anchor.
    pub host_time: u64,
    /// IO period index: `floor(elapsed / period)` from
    /// the anchor.
    pub period_index: u64,
}

impl AudioTimeStamp {
    /// A timestamp naming only a sample position (offline
    /// rendering records the guest's position; host time
    /// and period stay zero).
    pub fn at_sample(sample_time: f64) -> Self {
        Self {
            sample_time,
            host_time: 0,
            period_index: 0,
        }
    }
}

impl Default for AudioTimeStamp {
    fn default() -> Self {
        Self::at_sample(0.0)
    }
}

/// CoreAudio-style device clock for the output path.
///
/// The clock is an anchor pair (`anchor_sample_time`,
/// `anchor_host_time`) plus a sample rate and an IO
/// period size. Every query computes from the anchor
/// directly: the current sample time is
/// `anchor_sample + elapsed_host * rate`, and the zero
/// timestamp is the period boundary at or before now,
/// `period = floor(elapsed / period_duration)`. Nothing
/// advances one period per call, so after a stall the
/// first query lands on the current period instead of
/// lagging one period behind per missed call (iDroid
/// #407 semantics; oracle only, our own code).
///
/// Queries are monotonic: a host read behind the last
/// one handed out never surfaces, and the zero-timestamp
/// period never moves backwards. `freeze_at` stops the
/// clock at a host time (IO stopped); `resume_at`
/// re-anchors at the frozen sample time so stopped time
/// does not count as played samples.
#[derive(Debug)]
pub struct DeviceClock {
    sample_rate: u32,
    period_frames: u32,
    host_ticks_per_second: u64,
    anchor_sample_time: f64,
    anchor_host_time: u64,
    last_host_time: std::cell::Cell<u64>,
    last_zero_period: std::cell::Cell<u64>,
    frozen_host_time: std::cell::Cell<Option<u64>>,
}

impl DeviceClock {
    pub fn new(
        sample_rate: u32,
        period_frames: u32,
        host_ticks_per_second: u64,
        anchor_sample_time: f64,
        anchor_host_time: u64,
    ) -> Result<Self, AudioOutputError> {
        if sample_rate == 0 {
            return Err(AudioOutputError::InvalidSampleRate(sample_rate));
        }
        if period_frames == 0 {
            return Err(AudioOutputError::InvalidPeriodFrames(period_frames));
        }
        if host_ticks_per_second == 0 {
            return Err(AudioOutputError::InvalidHostTicksPerSecond(
                host_ticks_per_second,
            ));
        }
        Ok(Self {
            sample_rate,
            period_frames,
            host_ticks_per_second,
            anchor_sample_time,
            anchor_host_time,
            last_host_time: std::cell::Cell::new(anchor_host_time),
            last_zero_period: std::cell::Cell::new(0),
            frozen_host_time: std::cell::Cell::new(None),
        })
    }

    /// Anchor at sample time 0 and the host clock's
    /// current tick.
    pub fn anchored(
        sample_rate: u32,
        period_frames: u32,
        host: &dyn HostClock,
    ) -> Result<Self, AudioOutputError> {
        Self::new(
            sample_rate,
            period_frames,
            host.ticks_per_second(),
            0.0,
            host.host_time(),
        )
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn period_frames(&self) -> u32 {
        self.period_frames
    }

    pub fn host_ticks_per_second(&self) -> u64 {
        self.host_ticks_per_second
    }

    pub fn anchor_sample_time(&self) -> f64 {
        self.anchor_sample_time
    }

    pub fn anchor_host_time(&self) -> u64 {
        self.anchor_host_time
    }

    pub fn is_frozen(&self) -> bool {
        self.frozen_host_time.get().is_some()
    }

    /// Move the anchor to a new (sample, host) pair and
    /// clear the monotonic guards and any freeze. The
    /// caller owns continuity: pass the sample time the
    /// device should report at `anchor_host_time`.
    pub fn reanchor(&mut self, anchor_sample_time: f64, anchor_host_time: u64) {
        self.anchor_sample_time = anchor_sample_time;
        self.anchor_host_time = anchor_host_time;
        self.last_host_time.set(anchor_host_time);
        self.last_zero_period.set(0);
        self.frozen_host_time.set(None);
    }

    /// Stop the clock at `host_time`: later queries keep
    /// answering for that host time until `resume_at`.
    pub fn freeze_at(&self, host_time: u64) {
        let host = self.guarded_host_time(host_time);
        self.frozen_host_time.set(Some(host));
    }

    /// Restart a frozen clock at `host_time`, anchored at
    /// the frozen sample time so the stopped span adds no
    /// samples. A clock that is not frozen is left alone.
    pub fn resume_at(&mut self, host_time: u64) {
        if let Some(frozen) = self.frozen_host_time.get() {
            let sample = self.sample_time_at(frozen);
            self.reanchor(sample, host_time);
        }
    }

    /// Host time queries are answered for: the frozen
    /// host time while frozen, else `host_time` guarded
    /// monotonic non-decreasing and never before the
    /// anchor.
    fn guarded_host_time(&self, host_time: u64) -> u64 {
        if let Some(frozen) = self.frozen_host_time.get() {
            return frozen;
        }
        let guarded = host_time.max(self.last_host_time.get());
        self.last_host_time.set(guarded);
        guarded
    }

    fn elapsed_ticks(&self, host_time: u64) -> u64 {
        self.guarded_host_time(host_time)
            .saturating_sub(self.anchor_host_time)
    }

    /// IO period index at `host_time`, computed directly
    /// from the anchor:
    /// `floor(elapsed_ticks * rate / (period_frames * ticks_per_second))`.
    pub fn period_index_at(&self, host_time: u64) -> u64 {
        let elapsed = self.elapsed_ticks(host_time) as u128;
        let period = elapsed * self.sample_rate as u128
            / (self.period_frames as u128 * self.host_ticks_per_second as u128);
        period.min(u64::MAX as u128) as u64
    }

    /// Sample time in frames at `host_time`:
    /// `anchor_sample + elapsed_host * rate`, from the
    /// anchor on every call.
    pub fn sample_time_at(&self, host_time: u64) -> f64 {
        let elapsed = self.elapsed_ticks(host_time) as u128;
        let frames =
            (elapsed * self.sample_rate as u128) as f64 / self.host_ticks_per_second as f64;
        self.anchor_sample_time + frames
    }

    /// Host time at which the device reaches
    /// `sample_time`, through the same anchor (rounded
    /// to the nearest tick; sample times at or before
    /// the anchor map to the anchor host time).
    pub fn host_time_for_sample_time(&self, sample_time: f64) -> u64 {
        if !(sample_time > self.anchor_sample_time) {
            return self.anchor_host_time;
        }
        let ticks = ((sample_time - self.anchor_sample_time) * self.host_ticks_per_second as f64
            / self.sample_rate as f64)
            .round();
        self.anchor_host_time.saturating_add(ticks.max(0.0) as u64)
    }

    /// The (sample, host) pair at the most recent period
    /// boundary at or before `host_time` — CoreAudio's
    /// `GetZeroTimeStamp`. The period comes straight
    /// from the anchor, so one call after any stall
    /// answers the current period; repeated calls never
    /// move backwards. The host time is the anchor math
    /// for that boundary (floored to a tick, so the pair
    /// agrees to under one frame).
    pub fn zero_timestamp(&self, host_time: u64) -> AudioTimeStamp {
        let period = self
            .period_index_at(host_time)
            .max(self.last_zero_period.get());
        self.last_zero_period.set(period);
        let sample_time = self.anchor_sample_time + period as f64 * self.period_frames as f64;
        let host_offset =
            (period as u128 * self.period_frames as u128 * self.host_ticks_per_second as u128
                / self.sample_rate as u128) as u64;
        AudioTimeStamp {
            sample_time,
            host_time: self.anchor_host_time.saturating_add(host_offset),
            period_index: period,
        }
    }

    /// The (sample, host) pair for `host_time` itself:
    /// fractional sample time from the anchor, host time
    /// the guarded host read, period index the period
    /// the pair falls in.
    pub fn current_timestamp(&self, host_time: u64) -> AudioTimeStamp {
        let host = self.guarded_host_time(host_time);
        AudioTimeStamp {
            sample_time: self.sample_time_at(host),
            host_time: host,
            period_index: self.period_index_at(host),
        }
    }

    pub fn zero_timestamp_now(&self, host: &dyn HostClock) -> AudioTimeStamp {
        self.zero_timestamp(host.host_time())
    }

    pub fn current_timestamp_now(&self, host: &dyn HostClock) -> AudioTimeStamp {
        self.current_timestamp(host.host_time())
    }

    pub fn current_sample_time_now(&self, host: &dyn HostClock) -> f64 {
        self.sample_time_at(host.host_time())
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
///
/// The bridge owns the output device clock: `start`
/// anchors it at the frames written so far and the host
/// clock's current tick, `stop` freezes it, and the
/// zero/current timestamp queries answer from that
/// anchor. The host clock defaults to a monotonic
/// nanosecond clock; the Android bridge injects the
/// session mach clock through `new_with_host_clock` so
/// guest-visible host times are mach ticks.
pub struct AudioOutputBridge<S: AudioSink> {
    played: AudioPlayedLog,
    sample_rate: u32,
    channels: u16,
    state: OutputState,
    sink: S,
    clock: DeviceClock,
    host_clock: Box<dyn HostClock>,
}

impl<S: AudioSink> AudioOutputBridge<S> {
    pub fn new(sample_rate: u32, channels: u16, sink: S) -> Result<Self, AudioOutputError> {
        Self::new_with_host_clock(
            sample_rate,
            channels,
            sink,
            DEFAULT_PERIOD_FRAMES,
            Box::new(MonotonicHostClock::new()),
        )
    }

    pub fn new_with_host_clock(
        sample_rate: u32,
        channels: u16,
        sink: S,
        period_frames: u32,
        host_clock: Box<dyn HostClock>,
    ) -> Result<Self, AudioOutputError> {
        if sample_rate == 0 {
            return Err(AudioOutputError::InvalidSampleRate(sample_rate));
        }
        if channels == 0 {
            return Err(AudioOutputError::InvalidChannels(channels));
        }
        let clock = DeviceClock::anchored(sample_rate, period_frames, &*host_clock)?;
        Ok(Self {
            played: AudioPlayedLog::new(),
            sample_rate,
            channels,
            state: OutputState::Idle,
            sink,
            clock,
            host_clock,
        })
    }

    /// The output device clock guest timing calls read.
    pub fn device_clock(&self) -> &DeviceClock {
        &self.clock
    }

    /// Zero timestamp (most recent period boundary) from
    /// the device clock and the injected host clock.
    pub fn zero_timestamp(&self) -> AudioTimeStamp {
        self.clock.zero_timestamp_now(&*self.host_clock)
    }

    /// Current (sample, host) pair from the device clock
    /// and the injected host clock.
    pub fn current_timestamp(&self) -> AudioTimeStamp {
        self.clock.current_timestamp_now(&*self.host_clock)
    }

    pub fn current_sample_time(&self) -> f64 {
        self.clock.current_sample_time_now(&*self.host_clock)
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
        // Device time starts at the frames already
        // written (zero on a fresh bridge) and the host
        // clock's current tick.
        self.clock.reanchor(
            self.sink.frames_written() as f64,
            self.host_clock.host_time(),
        );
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
        // IO stopped: sample time stops advancing.
        self.clock.freeze_at(self.host_clock.host_time());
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

    /// 48 kHz, 480-frame periods (10 ms), 24 MHz host
    /// ticks: one period is exactly 240,000 ticks.
    fn clock_48k() -> DeviceClock {
        DeviceClock::new(48000, 480, 24_000_000, 0.0, 1_000_000).unwrap()
    }

    const PERIOD_TICKS_48K: u64 = 240_000;

    #[test]
    fn zero_timestamp_first_call_lands_on_current_period() {
        // 10.5 periods after the anchor, the first call
        // answers period 10. The advance-one-per-call
        // behavior this replaces answered period 1.
        let clock = clock_48k();
        let host = 1_000_000 + 10 * PERIOD_TICKS_48K + PERIOD_TICKS_48K / 2;
        let zero = clock.zero_timestamp(host);
        assert_eq!(zero.period_index, 10);
        assert_eq!(zero.sample_time, 4800.0);
        assert_eq!(zero.host_time, 1_000_000 + 10 * PERIOD_TICKS_48K);
    }

    #[test]
    fn zero_timestamp_stall_recovers_in_one_call() {
        let clock = clock_48k();
        let first = clock.zero_timestamp(1_000_000 + PERIOD_TICKS_48K);
        assert_eq!(first.period_index, 1);
        // A 1000-period stall: one call lands on the
        // current period, not one period per call.
        let host = 1_000_000 + 1001 * PERIOD_TICKS_48K + 7;
        let recovered = clock.zero_timestamp(host);
        assert_eq!(recovered.period_index, 1001);
        assert_eq!(recovered.sample_time, 1001.0 * 480.0);
    }

    #[test]
    fn device_clock_queries_are_monotonic() {
        let clock = clock_48k();
        let mut last_zero = clock.zero_timestamp(1_000_000);
        let mut last_current = clock.current_timestamp(1_000_000);
        // Forward reads, a backwards host read, and
        // repeated reads at one host time.
        let hosts = [
            1_000_000, 1_100_000, 1_100_000, 1_050_000, 2_000_000, 1_999_999, 5_000_000, 5_000_000,
        ];
        for host in hosts {
            let zero = clock.zero_timestamp(host);
            let current = clock.current_timestamp(host);
            assert!(zero.period_index >= last_zero.period_index);
            assert!(zero.sample_time >= last_zero.sample_time);
            assert!(zero.host_time >= last_zero.host_time);
            assert!(current.sample_time >= last_current.sample_time);
            assert!(current.host_time >= last_current.host_time);
            last_zero = zero;
            last_current = current;
        }
    }

    #[test]
    fn zero_timestamp_is_exact_boundary_with_anchor_host_time() {
        // 44.1 kHz with 512-frame periods does not divide
        // the 24 MHz tick evenly; the boundary sample
        // time is still exact and the host time is the
        // anchor math for that boundary.
        let clock = DeviceClock::new(44100, 512, 24_000_000, 1000.0, 7_000_000).unwrap();
        for host in [7_000_000u64, 7_123_456, 9_876_543, 100_000_000] {
            let zero = clock.zero_timestamp(host);
            let offset = zero.sample_time - 1000.0;
            assert_eq!(
                offset % 512.0,
                0.0,
                "sample {} not a boundary",
                zero.sample_time
            );
            assert_eq!(offset, zero.period_index as f64 * 512.0);
            let expected_host =
                7_000_000u128 + zero.period_index as u128 * 512 * 24_000_000 / 44100;
            assert_eq!(zero.host_time as u128, expected_host);
            // The boundary is at or before now.
            assert!(zero.host_time <= host.max(7_000_000) || zero.period_index == 0);
        }
    }

    #[test]
    fn sample_host_pair_is_consistent() {
        let clock = DeviceClock::new(44100, 512, 24_000_000, 0.0, 0).unwrap();
        for host in [0u64, 1, 41, 240_000, 24_000_000, 123_456_789] {
            let current = clock.current_timestamp(host);
            // Sample advance == host advance * rate within
            // rounding (under one frame).
            let from_host = current.host_time as f64 * 44100.0 / 24_000_000.0;
            assert!(
                (current.sample_time - from_host).abs() < 1.0,
                "host {host}: sample {} vs {from_host}",
                current.sample_time
            );
            let zero = clock.zero_timestamp(host);
            let zero_from_host = zero.host_time as f64 * 44100.0 / 24_000_000.0;
            let diff = zero.sample_time - zero_from_host;
            assert!(diff >= 0.0 && diff < 1.0, "zero diff {diff}");
            // Round trip through the anchor.
            let back = clock.host_time_for_sample_time(current.sample_time);
            assert!(back.abs_diff(current.host_time) <= 1);
        }
    }

    #[test]
    fn device_clock_freeze_and_resume_skip_stopped_time() {
        let mut clock = clock_48k();
        // Freeze 3.5 periods in, resume 100 periods later:
        // sample time continues from the frozen 1680
        // frames, not from 103.5 periods.
        clock.freeze_at(1_000_000 + 3 * PERIOD_TICKS_48K + PERIOD_TICKS_48K / 2);
        let frozen = clock.current_timestamp(1_000_000 + 50 * PERIOD_TICKS_48K);
        assert_eq!(frozen.sample_time, 1680.0);
        assert_eq!(
            clock
                .zero_timestamp(1_000_000 + 50 * PERIOD_TICKS_48K)
                .period_index,
            3
        );
        clock.resume_at(1_000_000 + 100 * PERIOD_TICKS_48K);
        let resumed = clock.current_timestamp(1_000_000 + 101 * PERIOD_TICKS_48K);
        assert_eq!(resumed.sample_time, 1680.0 + 480.0);
        assert_eq!(
            clock
                .zero_timestamp(1_000_000 + 101 * PERIOD_TICKS_48K)
                .period_index,
            1
        );
    }

    #[test]
    fn device_clock_rejects_bad_parameters() {
        assert!(DeviceClock::new(0, 512, 24_000_000, 0.0, 0).is_err());
        assert!(DeviceClock::new(44100, 0, 24_000_000, 0.0, 0).is_err());
        assert!(DeviceClock::new(44100, 512, 0, 0.0, 0).is_err());
    }

    #[test]
    fn bridge_device_clock_anchors_on_start_and_freezes_on_stop() {
        use std::cell::Cell;
        use std::rc::Rc;
        let ticks = Rc::new(Cell::new(1_000_000u64));
        let read = Rc::clone(&ticks);
        let host = FnHostClock::new(move || read.get(), 24_000_000);
        let mut bridge = AudioOutputBridge::new_with_host_clock(
            48000,
            1,
            WavFileSink::new(1),
            480,
            Box::new(host),
        )
        .unwrap();
        bridge.create().unwrap();
        bridge.start().unwrap();
        // 10.5 periods after start, first query: period 10.
        ticks.set(1_000_000 + 10 * PERIOD_TICKS_48K + PERIOD_TICKS_48K / 2);
        let zero = bridge.zero_timestamp();
        assert_eq!(zero.period_index, 10);
        assert_eq!(zero.sample_time, 4800.0);
        assert_eq!(bridge.current_sample_time(), 5040.0);
        bridge.stop().unwrap();
        ticks.set(1_000_000 + 100 * PERIOD_TICKS_48K);
        assert_eq!(bridge.current_sample_time(), 5040.0);
        assert_eq!(bridge.zero_timestamp().period_index, 10);
    }
}
