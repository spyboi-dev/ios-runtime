//! Host audio output channel: the device sink behind guest
//! AVFoundation playback.
//!
//! Shape follows the guest-audio-driver pattern (guest mixes,
//! host plays): each render tick, the media bridge hands this
//! channel the PCM spans every playing guest player produced
//! during that tick. Spans are resampled to the fixed output
//! format (44.1 kHz stereo PCM16), mixed, and appended to a
//! ring buffer. The Android launcher drains the ring through
//! JNI into an AudioTrack in stream mode, so the AudioTrack
//! clock paces playback on device. Probes drain the same ring
//! directly and assert sample counts and levels.
//!
//! The per-player `WavFileSink` in guest_media stays the test
//! sink: it records each player's gained span exactly as
//! before, so existing probe expectations are unchanged. This
//! channel is the second sink fed from the same spans.
//!
//! Session volume (AVAudioSession outputVolume) is tracked
//! here. Its single application point is Android's
//! STREAM_MUSIC system volume: the launcher maps this value
//! to stream steps and sets AudioManager, and the AudioTrack
//! gain stays 1.0, so the volume is never applied twice (a
//! guest at 1.0 is no longer silenced by a phone left at
//! zero). Android media-volume changes come back through
//! `set_session_volume_from_host` into this same store, so
//! guest reads (media op 70) and the launcher's guest-side
//! poll observe one value whichever side moved. Per-player
//! volume/mute gain is already applied to spans by the media
//! bridge before mixing.
//!
//! Clock drift: the guest tick clock and the AudioTrack DAC
//! clock differ by up to a few thousand ppm, and an uncorrected
//! ring absorbs that difference until it underruns or drops
//! (a 2 s ring lasts ~8 minutes from half-full at 2000 ppm).
//! The DAC is the nominal-rate reference and is never trimmed;
//! drift correction applies once, on the guest/producer side,
//! as a ring-level resample-ratio trim: the effective resample
//! step scales by (1 + trim_ppm/1e6), so a fast guest produces
//! proportionally fewer output frames. Drift is estimated over
//! 1 s windows of DAC demand from the conservation identity
//! (slip + fill change + drops - underruns) / demand, plus a
//! slow fill-centering term toward the half-full target. The
//! applied trim slews toward its target at 200 ppm/s so ratio
//! changes are inaudible, and clamps at ±4000 ppm. At zero
//! trim the step factor is exactly 1.0 and output is
//! byte-identical to the untrimmed path.
//!
//! Device clock: the channel owns a CoreAudio-style
//! device clock (`avfoundation::audio_output::DeviceClock`)
//! anchored at the session mach tick of the first audio
//! tick. Zero/current timestamps compute the period from
//! the anchor directly, so a stalled caller recovers in
//! one query instead of lagging a period per call. Guest
//! AudioUnit/AudioQueue dispatch does not exist yet;
//! these host-side queries are the surface it will read.

use avfoundation::audio_played::{AudioPath, AudioPlayedLog, AudioPlayedSummary};
use std::collections::HashMap;
use std::sync::Mutex;

use avfoundation::audio_output::{AudioTimeStamp, DeviceClock, DEFAULT_PERIOD_FRAMES};

pub const OUTPUT_RATE: u32 = 44100;
pub const OUTPUT_CHANNELS: u16 = 2;

/// IO period of the output device clock, in frames.
pub const OUTPUT_PERIOD_FRAMES: u32 = DEFAULT_PERIOD_FRAMES;

/// Host ticks are session mach ticks (24 MHz virtual
/// counter from `guest_libsystem::MachClock`), so guest
/// host times and device sample times share one anchor.
pub const HOST_TICKS_PER_SECOND: u64 = crate::guest_libsystem::MACH_TICKS_PER_SECOND;

/// Ring capacity in frames: two seconds of output audio.
/// Spans arrive per render tick (1/60 s), so two seconds
/// absorbs render hitches without dropping samples.
const RING_FRAMES: usize = OUTPUT_RATE as usize * 2;

/// Drift trim clamp, in ppm. Real guest/DAC clock mismatch
/// is far smaller; the clamp only bounds a bad estimate.
pub const MAX_TRIM_PPM: f64 = 4000.0;

/// How fast the applied trim may move toward its target,
/// in ppm per second of output audio. 200 ppm/s reaches a
/// 2000 ppm correction in 10 s, during which the ring fill
/// moves by under 500 frames, and the ratio change per tick
/// (~3.3 ppm at 60 Hz) is inaudible.
const TRIM_SLEW_PPM_PER_SEC: f64 = 200.0;

/// Ring fill the drift controller centers on: half the ring,
/// one second of audio, leaving a second of headroom each way.
pub const TARGET_FILL_FRAMES: usize = RING_FRAMES / 2;

/// DAC demand (frames) per drift-estimate window: one second.
const DRIFT_WINDOW_FRAMES: u64 = OUTPUT_RATE as u64;

/// Fill-centering correction clamp, in ppm. Centering only
/// removes residual fill offset; the drift estimate does the
/// rate matching.
const CENTERING_MAX_PPM: f64 = 500.0;

/// One player's gained PCM span for a tick, as produced by
/// the media bridge.
pub struct AudioSpan {
    pub player: u64,
    pub samples: Vec<i16>,
    pub channels: u16,
    pub rate: u32,
}

/// Counters describing what the channel has done. Probes
/// assert on these; the launcher does not read them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AudioStats {
    pub frames_pushed: u64,
    pub frames_pulled: u64,
    pub underrun_frames: u64,
    pub dropped_frames: u64,
    pub buffered_frames: u64,
    pub peak: i32,
    pub rms: f64,
    pub session_volume: f32,
    /// Applied resample-ratio trim, ppm (guest side only;
    /// positive means the guest clock runs fast and the trim
    /// drops frames).
    pub trim_ppm: f64,
    /// Trim target from the last drift window, ppm.
    pub target_trim_ppm: f64,
    /// Guest-vs-DAC drift estimate from the last completed
    /// window, ppm.
    pub drift_estimate_ppm: f64,
    /// Cumulative signed slip: frames the trim has dropped
    /// (positive) or inserted (negative) relative to the
    /// untrimmed resample.
    pub slip_frames: f64,
    /// Bumps on every actual session-volume change, guest or
    /// host originated. Probes assert on it; a future KVO
    /// surface can key off it.
    pub volume_generation: u64,
    /// True when the latest change came from the host
    /// (Android media volume) rather than the guest.
    pub volume_from_host: bool,
}

pub struct AudioChannel {
    played: AudioPlayedLog,
    ring: Vec<i16>,
    read_frame: usize,
    write_frame: usize,
    len_frames: usize,
    /// Per-source resample position carry, in input frames,
    /// so tick-sized spans resample without drift.
    phase: HashMap<u64, f64>,
    frames_pushed: u64,
    frames_pulled: u64,
    underrun_frames: u64,
    dropped_frames: u64,
    sum_sq: f64,
    peak: i32,
    session_volume: f32,
    /// Applied trim, ppm. Scales every resample step by
    /// (1 + trim_ppm/1e6); exactly 0.0 leaves the step
    /// bit-identical to the untrimmed path.
    trim_ppm: f64,
    target_trim_ppm: f64,
    drift_estimate_ppm: f64,
    slip_frames: f64,
    /// Drift-estimate window state. The window opens at the
    /// first pull (so prefill pushes never read as drift)
    /// and reopens immediately when it closes.
    window_active: bool,
    window_fill_start: i64,
    window_demand: u64,
    window_slip: f64,
    window_dropped_start: u64,
    window_underrun_start: u64,
    volume_generation: u64,
    volume_from_host: bool,
    /// Output device clock: sample/host pairs from one
    /// anchor on the session mach tick counter. Anchored
    /// at the first host tick the media bridge reports
    /// (device start); before that, queries anchor at
    /// the queried tick.
    clock: DeviceClock,
    clock_anchored: bool,
}

impl AudioChannel {
    pub fn new() -> Self {
        AudioChannel {
            played: AudioPlayedLog::new(),
            ring: vec![0; RING_FRAMES * OUTPUT_CHANNELS as usize],
            read_frame: 0,
            write_frame: 0,
            len_frames: 0,
            phase: HashMap::new(),
            frames_pushed: 0,
            frames_pulled: 0,
            underrun_frames: 0,
            dropped_frames: 0,
            sum_sq: 0.0,
            peak: 0,
            session_volume: 1.0,
            trim_ppm: 0.0,
            target_trim_ppm: 0.0,
            drift_estimate_ppm: 0.0,
            slip_frames: 0.0,
            window_active: false,
            window_fill_start: 0,
            window_demand: 0,
            window_slip: 0.0,
            window_dropped_start: 0,
            window_underrun_start: 0,
            volume_generation: 0,
            volume_from_host: false,
            clock: DeviceClock::new(
                OUTPUT_RATE,
                OUTPUT_PERIOD_FRAMES,
                HOST_TICKS_PER_SECOND,
                0.0,
                0,
            )
            .expect("output device clock parameters are valid"),
            clock_anchored: false,
        }
    }

    /// Anchor the device clock at `host_ticks` (session
    /// mach ticks) on first use: sample time 0 at device
    /// start. Later calls leave the anchor alone.
    pub fn anchor_clock(&mut self, host_ticks: u64) {
        if !self.clock_anchored {
            self.clock.reanchor(0.0, host_ticks);
            self.clock_anchored = true;
        }
    }

    pub fn device_clock(&self) -> &DeviceClock {
        &self.clock
    }

    pub fn clock_anchored(&self) -> bool {
        self.clock_anchored
    }

    /// Zero timestamp at `host_ticks`: the period
    /// boundary at or before now, computed from the
    /// anchor so one call after a stall lands on the
    /// current period.
    pub fn zero_timestamp(&mut self, host_ticks: u64) -> AudioTimeStamp {
        self.anchor_clock(host_ticks);
        self.clock.zero_timestamp(host_ticks)
    }

    /// Current (sample, host) pair at `host_ticks`.
    pub fn current_timestamp(&mut self, host_ticks: u64) -> AudioTimeStamp {
        self.anchor_clock(host_ticks);
        self.clock.current_timestamp(host_ticks)
    }

    pub fn reset(&mut self) {
        self.played = AudioPlayedLog::new();
        self.read_frame = 0;
        self.write_frame = 0;
        self.len_frames = 0;
        self.phase.clear();
        self.frames_pushed = 0;
        self.frames_pulled = 0;
        self.underrun_frames = 0;
        self.dropped_frames = 0;
        self.sum_sq = 0.0;
        self.peak = 0;
        self.session_volume = 1.0;
        self.trim_ppm = 0.0;
        self.target_trim_ppm = 0.0;
        self.drift_estimate_ppm = 0.0;
        self.slip_frames = 0.0;
        self.window_active = false;
        self.window_fill_start = 0;
        self.window_demand = 0;
        self.window_slip = 0.0;
        self.window_dropped_start = 0;
        self.window_underrun_start = 0;
        self.volume_generation = 0;
        self.volume_from_host = false;
        self.clock.reanchor(0.0, 0);
        self.clock_anchored = false;
    }

    /// Applied drift trim in ppm (guest side only; the DAC
    /// side is never trimmed).
    pub fn trim_ppm(&self) -> f64 {
        self.trim_ppm
    }

    /// Move the applied trim toward its target, slew-limited
    /// by the tick's audio duration so the ratio never steps.
    fn slew_trim(&mut self, tick_seconds: f64) {
        let max_delta = TRIM_SLEW_PPM_PER_SEC * tick_seconds.max(0.0);
        let delta = (self.target_trim_ppm - self.trim_ppm).clamp(-max_delta, max_delta);
        self.trim_ppm = (self.trim_ppm + delta).clamp(-MAX_TRIM_PPM, MAX_TRIM_PPM);
    }

    /// Close a drift window: estimate guest-vs-DAC drift from
    /// frame conservation over the window and retarget the
    /// trim. Untrimmed production minus DAC demand equals
    /// slip + fill change + drops - underruns, all measured
    /// in output frames, so the estimate is exact up to
    /// resample phase quantization (±1 frame per window).
    fn close_drift_window(&mut self) {
        let demand = self.window_demand as f64;
        if demand > 0.0 {
            let fill_change = self.len_frames as i64 - self.window_fill_start;
            let dropped = (self.dropped_frames - self.window_dropped_start) as i64;
            let underrun = (self.underrun_frames - self.window_underrun_start) as i64;
            let excess = self.window_slip + (fill_change + dropped - underrun) as f64;
            self.drift_estimate_ppm = excess / demand * 1.0e6;
            // Center the fill on the half-full target over
            // ~60 s: enough to remove residual offset without
            // fighting the rate estimate.
            let offset = self.len_frames as f64 - TARGET_FILL_FRAMES as f64;
            let centering = (offset / (OUTPUT_RATE as f64 * 60.0) * 1.0e6)
                .clamp(-CENTERING_MAX_PPM, CENTERING_MAX_PPM);
            self.target_trim_ppm =
                (self.drift_estimate_ppm + centering).clamp(-MAX_TRIM_PPM, MAX_TRIM_PPM);
        }
        // Reopen immediately so pushes before the next pull
        // belong to the new window.
        self.window_fill_start = self.len_frames as i64;
        self.window_demand = 0;
        self.window_slip = 0.0;
        self.window_dropped_start = self.dropped_frames;
        self.window_underrun_start = self.underrun_frames;
        self.window_active = true;
    }

    /// Guest-originated set (AVAudioSession outputVolume,
    /// media op 69). The generation bumps only on an actual
    /// change, so a repeated set of the same value is not a
    /// new volume event.
    pub fn set_session_volume(&mut self, volume: f32) {
        self.apply_session_volume(volume, false);
    }

    /// Host-originated set: Android's media volume changed
    /// (volume keys, another app, route default). Lands in
    /// the same store guest reads observe, so op 70 and any
    /// volume-change surface see the phone's value.
    pub fn set_session_volume_from_host(&mut self, volume: f32) {
        self.apply_session_volume(volume, true);
    }

    fn apply_session_volume(&mut self, volume: f32, from_host: bool) {
        let clamped = volume.clamp(0.0, 1.0);
        if clamped != self.session_volume {
            self.session_volume = clamped;
            self.volume_generation += 1;
            self.volume_from_host = from_host;
        }
    }

    pub fn session_volume(&self) -> f32 {
        self.session_volume
    }

    pub fn session_volume_generation(&self) -> u64 {
        self.volume_generation
    }

    pub fn session_volume_from_host(&self) -> bool {
        self.volume_from_host
    }

    /// Resample one span to output-format stereo f32 frames
    /// (values in i16 range), advancing the source phase.
    /// The step carries the ring-level drift trim (guest side
    /// only): step = nominal * (1 + trim_ppm/1e6). At zero
    /// trim the factor is exactly 1.0 and the output is
    /// byte-identical to the untrimmed resample.
    fn resample_span(&mut self, span: &AudioSpan) -> Vec<f32> {
        let channels = span.channels.max(1) as usize;
        let in_frames = span.samples.len() / channels;
        if in_frames == 0 || span.rate == 0 {
            return Vec::new();
        }
        let step = span.rate as f64 / OUTPUT_RATE as f64 * (1.0 + self.trim_ppm / 1.0e6);
        let mut pos = *self.phase.get(&span.player).unwrap_or(&0.0);
        let mut out = Vec::new();
        while pos < in_frames as f64 {
            let base = pos.floor() as usize;
            let frac = (pos - base as f64) as f32;
            let next = (base + 1).min(in_frames - 1);
            for ch in 0..OUTPUT_CHANNELS as usize {
                let src_ch = ch.min(channels - 1);
                let a = span.samples[base * channels + src_ch] as f32;
                let b = span.samples[next * channels + src_ch] as f32;
                out.push(a + (b - a) * frac);
            }
            pos += step;
        }
        self.phase.insert(span.player, pos - in_frames as f64);
        // Slip: each output frame consumes trim/1e6 extra
        // output-frames worth of input versus the nominal
        // step, so the trim drops (positive) or inserts
        // (negative) that many frames in total.
        let slip = (out.len() / OUTPUT_CHANNELS as usize) as f64 * self.trim_ppm / 1.0e6;
        self.slip_frames += slip;
        if self.window_active {
            self.window_slip += slip;
        }
        out
    }

    /// Mix one tick's spans and append the result to the ring.
    /// Spans from the same tick cover the same time window, so
    /// they sum sample-wise; shorter resampled blocks pad with
    /// silence to the longest.
    pub fn mix_tick(&mut self, spans: &[AudioSpan]) {
        if spans.is_empty() {
            return;
        }
        for span in spans {
            self.played.record(AudioPath::GuestPcm, &span.samples);
        }
        // Slew the drift trim by this tick's audio duration
        // before resampling, so the ratio moves smoothly.
        let tick_seconds = spans
            .iter()
            .filter(|s| s.rate > 0)
            .map(|s| (s.samples.len() / s.channels.max(1) as usize) as f64 / s.rate as f64)
            .fold(0.0f64, f64::max);
        self.slew_trim(tick_seconds);
        let blocks: Vec<Vec<f32>> = spans.iter().map(|s| self.resample_span(s)).collect();
        let frames = blocks.iter().map(|b| b.len() / 2).max().unwrap_or(0);
        if frames == 0 {
            return;
        }
        let mut mixed = vec![0f32; frames * 2];
        for block in &blocks {
            for (i, v) in block.iter().enumerate() {
                mixed[i] += *v;
            }
        }
        for frame in 0..frames {
            for ch in 0..2 {
                let v = mixed[frame * 2 + ch].round().clamp(-32768.0, 32767.0) as i16;
                self.push_sample(frame, ch, v);
            }
        }
        self.frames_pushed += frames as u64;
    }

    fn push_sample(&mut self, _frame: usize, ch: usize, v: i16) {
        if ch == 0 && self.len_frames == RING_FRAMES {
            // Ring full: drop the oldest frame.
            self.read_frame = (self.read_frame + 1) % RING_FRAMES;
            self.len_frames -= 1;
            self.dropped_frames += 1;
        }
        let idx = self.write_frame * 2 + ch;
        self.ring[idx] = v;
        if ch == 1 {
            self.write_frame = (self.write_frame + 1) % RING_FRAMES;
            self.len_frames += 1;
        }
        let mag = (v as i32).abs();
        if mag > self.peak {
            self.peak = mag;
        }
        self.sum_sq += (v as f64) * (v as f64);
    }

    /// Copy up to `out.len()/2` frames into `out` (stereo
    /// interleaved). Shortfalls pad with silence and count as
    /// underrun, matching a stream-mode AudioTrack writer.
    /// Returns frames written (always fills `out`).
    pub fn pull(&mut self, out: &mut [i16]) -> usize {
        let want = out.len() / 2;
        let take = want.min(self.len_frames);
        for i in 0..take {
            let src = self.read_frame * 2;
            out[i * 2] = self.ring[src];
            out[i * 2 + 1] = self.ring[src + 1];
            self.read_frame = (self.read_frame + 1) % RING_FRAMES;
        }
        self.len_frames -= take;
        for i in take..want {
            out[i * 2] = 0;
            out[i * 2 + 1] = 0;
        }
        self.underrun_frames += (want - take) as u64;
        self.frames_pulled += want as u64;
        if !self.window_active {
            // First pull opens the drift window from the
            // post-pull state: pushes made before it
            // (prefill) and this pull itself are not drift,
            // so neither enters the estimate.
            self.window_fill_start = self.len_frames as i64;
            self.window_demand = 0;
            self.window_slip = 0.0;
            self.window_dropped_start = self.dropped_frames;
            self.window_underrun_start = self.underrun_frames;
            self.window_active = true;
        } else {
            self.window_demand += want as u64;
            if self.window_demand >= DRIFT_WINDOW_FRAMES {
                self.close_drift_window();
            }
        }
        want
    }

    /// Audio-played summary for the guest PCM slices mixed
    /// into this channel, with the session output route and
    /// volume. The first call starts recording; later calls
    /// drain new slices into running totals.
    pub fn played_summary(&mut self) -> AudioPlayedSummary {
        let route = self.output_route();
        let summary = self.played.summary(&route, self.session_volume);
        crate::crash_record::set_audio_note(&summary.sound_played_line());
        summary
    }

    fn output_route(&self) -> String {
        match avfoundation::audio_session_property(avfoundation::PROPERTY_AUDIO_ROUTE) {
            Ok(avfoundation::AudioSessionProperty::Route(name)) => name,
            _ => "Speaker".to_string(),
        }
    }

    /// Refresh the crash record's sampled audio note from
    /// the current counts, without draining them. Called on
    /// the global channel as guest PCM lands so a crash
    /// record carries what played before the fault.
    pub(crate) fn refresh_audio_note(&mut self) {
        let route = self.output_route();
        let summary = self.played.peek_summary(&route, self.session_volume);
        crate::crash_record::set_audio_note(&summary.sound_played_line());
    }

    pub fn stats(&self) -> AudioStats {
        let samples = (self.frames_pushed * 2).max(1) as f64;
        AudioStats {
            frames_pushed: self.frames_pushed,
            frames_pulled: self.frames_pulled,
            underrun_frames: self.underrun_frames,
            dropped_frames: self.dropped_frames,
            buffered_frames: self.len_frames as u64,
            peak: self.peak,
            rms: (self.sum_sq / samples).sqrt(),
            session_volume: self.session_volume,
            trim_ppm: self.trim_ppm,
            target_trim_ppm: self.target_trim_ppm,
            drift_estimate_ppm: self.drift_estimate_ppm,
            slip_frames: self.slip_frames,
            volume_generation: self.volume_generation,
            volume_from_host: self.volume_from_host,
        }
    }
}

static AUDIO: Mutex<Option<AudioChannel>> = Mutex::new(None);

fn with_channel<R>(f: impl FnOnce(&mut AudioChannel) -> R) -> R {
    let mut guard = AUDIO.lock().unwrap();
    let channel = guard.get_or_insert_with(AudioChannel::new);
    f(channel)
}

/// Mix one render tick's player spans into the output ring.
pub fn mix_tick(spans: &[AudioSpan]) {
    with_channel(|c| {
        c.mix_tick(spans);
        c.refresh_audio_note();
    });
}

/// Drain PCM for the device writer. Fills `out` fully,
/// padding silence on underrun. Returns frames written.
pub fn pull_pcm(out: &mut [i16]) -> usize {
    with_channel(|c| c.pull(out))
}

pub fn stats() -> AudioStats {
    with_channel(|c| c.stats())
}

pub fn reset() {
    with_channel(|c| c.reset());
}

pub fn set_session_volume(volume: f32) {
    with_channel(|c| c.set_session_volume(volume));
}

pub fn session_volume() -> f32 {
    with_channel(|c| c.session_volume())
}

/// Host-originated session volume (Android media volume),
/// clamped to 0..=1. Returns the applied value.
pub fn set_session_volume_from_host(volume: f32) -> f32 {
    with_channel(|c| {
        c.set_session_volume_from_host(volume);
        c.session_volume()
    })
}

pub fn session_volume_generation() -> u64 {
    with_channel(|c| c.session_volume_generation())
}

pub fn session_volume_from_host() -> bool {
    with_channel(|c| c.session_volume_from_host())
}

/// Anchor the output device clock at the session mach
/// tick of the first audio tick (device start).
pub fn anchor_clock(host_ticks: u64) {
    with_channel(|c| c.anchor_clock(host_ticks));
}

/// Zero timestamp of the output device at `host_ticks`
/// (session mach ticks).
pub fn zero_timestamp(host_ticks: u64) -> AudioTimeStamp {
    with_channel(|c| c.zero_timestamp(host_ticks))
}

/// Current (sample, host) pair of the output device at
/// `host_ticks` (session mach ticks).
pub fn current_timestamp(host_ticks: u64) -> AudioTimeStamp {
    with_channel(|c| c.current_timestamp(host_ticks))
}

/// Audio-played summary for the output channel (guest PCM
/// slices, output route, session volume).
pub fn played_summary() -> AudioPlayedSummary {
    with_channel(|c| c.played_summary())
}

/// The summary as one line for the diagnostics card.
pub fn played_summary_line() -> String {
    played_summary().to_line()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span(player: u64, samples: Vec<i16>, channels: u16, rate: u32) -> AudioSpan {
        AudioSpan {
            player,
            samples,
            channels,
            rate,
        }
    }

    #[test]
    fn resamples_8k_mono_to_44100_stereo_without_drift() {
        let mut ch = AudioChannel::new();
        // 60 ticks of 1/60 s at 8 kHz mono: 133 or 134 frames
        // per tick (8000/60 = 133.33), 8000 frames total.
        let mut fed = 0usize;
        for tick in 0..60 {
            let n = if tick % 3 == 2 { 134 } else { 133 };
            fed += n;
            let samples: Vec<i16> = (0..n).map(|i| ((i % 8) as i16) * 1000).collect();
            ch.mix_tick(&[span(1, samples, 1, 8000)]);
        }
        assert_eq!(fed, 8000);
        let stats = ch.stats();
        // One second in, one second out: 44100 frames ±1.
        assert!(
            (stats.frames_pushed as i64 - 44100).abs() <= 1,
            "pushed {}",
            stats.frames_pushed
        );
        assert_eq!(stats.dropped_frames, 0);
        assert!(stats.peak > 0);
        assert!(stats.rms > 0.0);
    }

    #[test]
    fn pull_pads_silence_and_counts_underrun() {
        let mut ch = AudioChannel::new();
        ch.mix_tick(&[span(1, vec![1000; 441], 1, 44100)]);
        let mut out = vec![7i16; 441 * 2 + 100];
        let frames = ch.pull(&mut out);
        assert_eq!(frames, 491);
        assert_eq!(out[0], 1000);
        assert_eq!(out[1], 1000); // mono duplicated to stereo
        assert_eq!(out[441 * 2], 0);
        let stats = ch.stats();
        assert_eq!(stats.underrun_frames, 50);
        assert_eq!(stats.buffered_frames, 0);
    }

    #[test]
    fn mixes_two_players_samplewise_with_clamp() {
        let mut ch = AudioChannel::new();
        ch.mix_tick(&[
            span(1, vec![20000; 10], 1, 44100),
            span(2, vec![20000; 10], 1, 44100),
        ]);
        let mut out = vec![0i16; 20];
        ch.pull(&mut out);
        assert_eq!(out[0], 32767);
        assert_eq!(ch.stats().peak, 32767);
    }

    #[test]
    fn ring_drops_oldest_when_full() {
        let mut ch = AudioChannel::new();
        let big = vec![500i16; RING_FRAMES + 100];
        ch.mix_tick(&[span(1, big, 1, 44100)]);
        let stats = ch.stats();
        assert_eq!(stats.buffered_frames, RING_FRAMES as u64);
        assert_eq!(stats.dropped_frames, 100);
    }

    #[test]
    fn trim_target_clamps_and_applied_trim_slews() {
        let mut ch = AudioChannel::new();
        // Prefill to target, then a guest running 20,000 ppm
        // fast (750 frames per 735-frame tick): the estimate
        // must clamp the target at MAX_TRIM_PPM and the
        // applied trim must slew at 200 ppm/s, not step.
        ch.mix_tick(&[span(1, vec![100; TARGET_FILL_FRAMES], 1, 44100)]);
        let mut out = vec![0i16; 735 * 2];
        // The window opens at the first pull, so 61 ticks
        // accumulate the first 44,100 frames of demand.
        for _ in 0..61 {
            ch.mix_tick(&[span(1, vec![100; 750], 1, 44100)]);
            ch.pull(&mut out);
        }
        // First 1 s window just closed.
        assert_eq!(ch.stats().target_trim_ppm, MAX_TRIM_PPM);
        assert_eq!(ch.trim_ppm(), 0.0);
        for _ in 0..60 {
            ch.mix_tick(&[span(1, vec![100; 750], 1, 44100)]);
            ch.pull(&mut out);
        }
        // One more second of slewing at 200 ppm/s (60 ticks
        // of 750 input frames is 1.02 s of guest audio).
        let trim = ch.trim_ppm();
        assert!(trim > 190.0 && trim < 210.0, "trim {trim}");
        assert!(ch.stats().slip_frames > 0.0);
        ch.reset();
        assert_eq!(ch.trim_ppm(), 0.0);
        assert_eq!(ch.stats().slip_frames, 0.0);
        assert_eq!(ch.stats().target_trim_ppm, 0.0);
    }

    #[test]
    fn guest_pcm_counts_feed_crash_audio_note() {
        // Channel-level counts behind the crash note. The
        // global note itself is asserted in
        // audio_played_probe, whose process owns the global
        // channel; lib tests share that global with guest
        // media tests, so they must not assert on it here.
        let mut ch = AudioChannel::new();
        // First summary starts recording; nothing played yet.
        let s0 = ch.played_summary();
        assert_eq!(s0.sound_played_line(), "sound played: none");
        // A silent slice counts as an event, not audible.
        ch.mix_tick(&[span(1, vec![0; 64], 1, 44100)]);
        let route = ch.output_route();
        let peek = ch.played.peek_summary(&route, ch.session_volume);
        assert_eq!(peek.sound_played_line(), "sound played: guest pcm 1 (0 audible)");
        // An audible slice accumulates; the peek does not
        // drain, so the summary reports the same totals.
        ch.mix_tick(&[span(1, vec![7; 64], 1, 44100)]);
        let summary = ch.played_summary();
        assert_eq!(summary.sound_played_line(), "sound played: guest pcm 2 (1 audible)");
        assert_eq!(
            summary.counts(AudioPath::GuestPcm),
            avfoundation::audio_played::PathCounts { events: 2, audible: 1 }
        );
    }

    #[test]
    fn session_volume_clamps_and_resets() {
        let mut ch = AudioChannel::new();
        ch.set_session_volume(0.5);
        assert_eq!(ch.session_volume(), 0.5);
        ch.set_session_volume(2.0);
        assert_eq!(ch.session_volume(), 1.0);
        ch.reset();
        assert_eq!(ch.session_volume(), 1.0);
        assert_eq!(ch.stats().frames_pushed, 0);
    }

    #[test]
    fn host_volume_reaches_session_store_and_bumps_generation() {
        let mut ch = AudioChannel::new();
        assert_eq!(ch.session_volume_generation(), 0);
        // Android volume key: the host value lands in the
        // same store media op 70 reads.
        ch.set_session_volume_from_host(0.25);
        assert_eq!(ch.session_volume(), 0.25);
        assert_eq!(ch.session_volume_generation(), 1);
        assert!(ch.session_volume_from_host());
        assert_eq!(ch.stats().session_volume, 0.25);
        assert_eq!(ch.stats().volume_generation, 1);
        assert!(ch.stats().volume_from_host);
    }

    #[test]
    fn guest_set_overrides_host_and_same_value_does_not_bump() {
        let mut ch = AudioChannel::new();
        ch.set_session_volume_from_host(0.25);
        // Guest raises the volume back: guest origin wins.
        ch.set_session_volume(0.75);
        assert_eq!(ch.session_volume(), 0.75);
        assert_eq!(ch.session_volume_generation(), 2);
        assert!(!ch.session_volume_from_host());
        // Re-setting the current value from either side is
        // not a new volume event.
        ch.set_session_volume(0.75);
        ch.set_session_volume_from_host(0.75);
        assert_eq!(ch.session_volume_generation(), 2);
        assert!(!ch.session_volume_from_host());
    }

    #[test]
    fn host_volume_clamps_and_reset_clears_origin() {
        let mut ch = AudioChannel::new();
        ch.set_session_volume_from_host(1.5);
        assert_eq!(ch.session_volume(), 1.0);
        ch.set_session_volume_from_host(-0.5);
        assert_eq!(ch.session_volume(), 0.0);
        ch.reset();
        assert_eq!(ch.session_volume(), 1.0);
        assert_eq!(ch.session_volume_generation(), 0);
        assert!(!ch.session_volume_from_host());
    }
}
