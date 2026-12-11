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
//! bridge before mixing and is separate from session volume.

use std::collections::HashMap;
use std::sync::Mutex;

pub const OUTPUT_RATE: u32 = 44100;
pub const OUTPUT_CHANNELS: u16 = 2;

/// Ring capacity in frames: two seconds of output audio.
/// Spans arrive per render tick (1/60 s), so two seconds
/// absorbs render hitches without dropping samples.
const RING_FRAMES: usize = OUTPUT_RATE as usize * 2;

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
    /// Bumps on every actual session-volume change, guest or
    /// host originated. Probes assert on it; a future KVO
    /// surface can key off it.
    pub volume_generation: u64,
    /// True when the latest change came from the host
    /// (Android media volume) rather than the guest.
    pub volume_from_host: bool,
}

pub struct AudioChannel {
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
    volume_generation: u64,
    volume_from_host: bool,
}

impl AudioChannel {
    pub fn new() -> Self {
        AudioChannel {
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
            volume_generation: 0,
            volume_from_host: false,
        }
    }

    pub fn reset(&mut self) {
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
        self.volume_generation = 0;
        self.volume_from_host = false;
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
    fn resample_span(&mut self, span: &AudioSpan) -> Vec<f32> {
        let channels = span.channels.max(1) as usize;
        let in_frames = span.samples.len() / channels;
        if in_frames == 0 || span.rate == 0 {
            return Vec::new();
        }
        let step = span.rate as f64 / OUTPUT_RATE as f64;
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
        want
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
    with_channel(|c| c.mix_tick(spans));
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
