//! AudioQueue offline rendering: the compressed-music decode path.
//!
//! Semantics (PortQuarry round 34 oracle, behavior only; that
//! project is Apache-2.0 and this is our own implementation):
//! FMOD-style guests decode music through `AudioQueueOfflineRender`,
//! pulling decoded frames at the guest's own pace. There is no
//! realtime clock anywhere in the offline path — the guest's pull
//! pace is the clock. The guest creates an output queue with a
//! format (`AudioQueueNewOutput`), sets the offline render format
//! (`AudioQueueSetOfflineRenderFormat`), then repeatedly calls
//! `AudioQueueOfflineRender` to fill a buffer with up to a
//! requested number of frames.
//!
//! Scope: this module is the offline-render core only. Realtime
//! AudioQueue output (Start/Prime, enqueueing buffers, the output
//! callback firing on a hardware clock) is out of scope; the
//! callback a guest passes to `AudioQueueNewOutput` is replaced
//! here by a [`FrameSource`], which is what the offline path pulls
//! from. Guest bridge dispatch for the `AudioQueue*` symbols is a
//! separate follow-up; this module is the core it will call.
//!
//! Rendered audio is real decoded PCM: [`DecodedPcmSource`] wraps
//! the `system_sounds` decoders (WAV/AIFF/CAF to interleaved i16),
//! so a render returns the decoder's actual samples. Nothing here
//! synthesizes or fakes decoded audio.

use crate::audio_output::{AudioOutputError, AudioSink};
use crate::audio_played::{AudioPath, AudioPlayedLog, AudioPlayedSummary};
use crate::system_sounds::{decode_sound_bytes, DecodedAudio, SystemSoundError};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;

#[derive(Debug, PartialEq)]
pub enum AudioQueueError {
    /// No queue was ever created with this id.
    UnknownQueueId(u32),
    /// The id existed but was disposed.
    DisposedQueueId(u32),
    /// Sample rate is zero, negative, or not finite.
    InvalidSampleRate(f64),
    /// Channel count is zero or above the supported ceiling.
    InvalidChannels(u32),
    /// Bits per channel outside the PCM set this surface accepts.
    InvalidBitsPerChannel(u32),
    /// `offline_render` was called before
    /// `set_offline_render_format`.
    OfflineFormatNotSet(u32),
    /// The offline render format disagrees with the queue format
    /// on a field that must agree.
    FormatMismatch {
        field: &'static str,
        queue: String,
        render: String,
    },
    /// The render format is well-formed but this core cannot
    /// render it (only 16-bit integer PCM is renderable; the
    /// decode sources produce interleaved i16).
    UnsupportedRenderFormat(String),
    /// The decode source's format disagrees with the render
    /// format, so its frames cannot fill the render buffer
    /// without conversion this core does not perform.
    SourceFormatMismatch {
        field: &'static str,
        source: String,
        render: String,
    },
    /// The caller's buffer cannot hold the requested frames.
    BufferTooSmall {
        needed_samples: usize,
        buffer_samples: usize,
    },
    /// Decoding the source bytes failed.
    Decode(SystemSoundError),
    /// Enqueueing a buffer with no samples.
    EmptyBuffer,
    /// Writing a played buffer to the output sink failed.
    Output(AudioOutputError),
}

impl fmt::Display for AudioQueueError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownQueueId(id) => write!(f, "unknown audio queue id {id}"),
            Self::DisposedQueueId(id) => write!(f, "audio queue id {id} was disposed"),
            Self::InvalidSampleRate(r) => write!(f, "invalid sample rate {r}"),
            Self::InvalidChannels(c) => write!(f, "invalid channel count {c}"),
            Self::InvalidBitsPerChannel(b) => {
                write!(f, "invalid bits per channel {b}")
            }
            Self::OfflineFormatNotSet(id) => {
                write!(f, "audio queue {id} has no offline render format set")
            }
            Self::FormatMismatch {
                field,
                queue,
                render,
            } => write!(
                f,
                "offline render format {field} {render} does not match queue format {queue}"
            ),
            Self::UnsupportedRenderFormat(m) => {
                write!(f, "unsupported offline render format: {m}")
            }
            Self::SourceFormatMismatch {
                field,
                source,
                render,
            } => write!(
                f,
                "decode source {field} {source} does not match render format {render}"
            ),
            Self::BufferTooSmall {
                needed_samples,
                buffer_samples,
            } => write!(
                f,
                "render buffer holds {buffer_samples} samples, {needed_samples} needed"
            ),
            Self::Decode(e) => write!(f, "decode source error: {e}"),
            Self::EmptyBuffer => write!(f, "audio queue buffer is empty"),
            Self::Output(e) => write!(f, "audio output error: {e}"),
        }
    }
}

impl std::error::Error for AudioQueueError {}

impl From<AudioOutputError> for AudioQueueError {
    fn from(e: AudioOutputError) -> Self {
        Self::Output(e)
    }
}

impl From<SystemSoundError> for AudioQueueError {
    fn from(e: SystemSoundError) -> Self {
        Self::Decode(e)
    }
}

type Result<T> = std::result::Result<T, AudioQueueError>;

/// The subset of `AudioStreamBasicDescription` this core models:
/// linear PCM described by sample rate, channel count, bits per
/// channel, float vs integer samples, and interleaved vs planar
/// layout. Derived fields (bytes per frame/packet) are computed,
/// not stored, so they cannot disagree with the stored facts.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AudioStreamFormat {
    pub sample_rate: f64,
    pub channels: u32,
    pub bits_per_channel: u32,
    pub is_float: bool,
    pub interleaved: bool,
}

/// Highest channel count this surface accepts. Guests use mono or
/// stereo in practice; the ceiling exists so a corrupt format is a
/// typed refusal instead of a huge allocation downstream.
pub const MAX_CHANNELS: u32 = 32;

impl AudioStreamFormat {
    /// 16-bit signed integer PCM, interleaved — the format the
    /// decode sources produce and the only sample type the
    /// offline render path writes.
    pub fn pcm_i16(sample_rate: f64, channels: u32) -> Self {
        Self {
            sample_rate,
            channels,
            bits_per_channel: 16,
            is_float: false,
            interleaved: true,
        }
    }

    pub fn validate(&self) -> Result<()> {
        if !self.sample_rate.is_finite() || self.sample_rate <= 0.0 {
            return Err(AudioQueueError::InvalidSampleRate(self.sample_rate));
        }
        if self.channels == 0 || self.channels > MAX_CHANNELS {
            return Err(AudioQueueError::InvalidChannels(self.channels));
        }
        if !matches!(self.bits_per_channel, 8 | 16 | 24 | 32) {
            return Err(AudioQueueError::InvalidBitsPerChannel(
                self.bits_per_channel,
            ));
        }
        Ok(())
    }

    /// Bytes one frame occupies in a render buffer.
    pub fn bytes_per_frame(&self) -> u32 {
        self.channels * (self.bits_per_channel / 8)
    }

    /// Whether the offline render path can write this format.
    /// Only 16-bit integer PCM is renderable: the decode sources
    /// produce i16 samples, and writing them into a float or
    /// 24-bit buffer would be a conversion this core does not
    /// perform. Interleaved and planar layouts are both written.
    fn check_renderable(&self) -> Result<()> {
        if self.is_float {
            return Err(AudioQueueError::UnsupportedRenderFormat(
                "float samples; only 16-bit integer PCM renders".into(),
            ));
        }
        if self.bits_per_channel != 16 {
            return Err(AudioQueueError::UnsupportedRenderFormat(format!(
                "{}-bit samples; only 16-bit integer PCM renders",
                self.bits_per_channel
            )));
        }
        Ok(())
    }
}

/// The subset of `AudioTimeStamp` the offline path reads: the
/// guest's sample-time position. Rendering is sequential — the
/// source cursor is the position — so the timestamp is recorded
/// for the guest's bookkeeping, not used to seek.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AudioTimeStamp {
    pub sample_time: f64,
    pub sample_time_valid: bool,
}

impl AudioTimeStamp {
    pub fn at_sample(sample_time: f64) -> Self {
        Self {
            sample_time,
            sample_time_valid: true,
        }
    }
}

impl Default for AudioTimeStamp {
    fn default() -> Self {
        Self {
            sample_time: 0.0,
            sample_time_valid: false,
        }
    }
}

/// A pull source of decoded PCM frames for offline rendering.
/// Implementations produce interleaved i16 frames in their own
/// format; the queue checks that format against the render format
/// before pulling, so a source never has to convert.
pub trait FrameSource {
    /// The format of the frames this source produces.
    fn format(&self) -> AudioStreamFormat;

    /// Write up to `out.len() / channels` interleaved frames
    /// into `out` and return how many frames were written.
    /// Returning 0 means end of stream; a short return is the
    /// final partial block.
    fn read_frames(&mut self, out: &mut [i16]) -> usize;

    /// Frames not yet read, when the source knows its length.
    fn frames_remaining(&self) -> Option<usize>;
}

/// A [`FrameSource`] over audio decoded by the `system_sounds`
/// decoders (WAV/AIFF/CAF). The samples rendered are the
/// decoder's output, frame for frame.
#[derive(Debug, Clone)]
pub struct DecodedPcmSource {
    audio: DecodedAudio,
    cursor_frames: usize,
}

impl DecodedPcmSource {
    pub fn from_decoded(audio: DecodedAudio) -> Self {
        Self {
            audio,
            cursor_frames: 0,
        }
    }

    /// Decode WAV/AIFF/CAF bytes with the existing decoders and
    /// serve the result as a frame source.
    pub fn from_sound_bytes(bytes: &[u8]) -> Result<Self> {
        Ok(Self::from_decoded(decode_sound_bytes(bytes)?))
    }

    pub fn decoded(&self) -> &DecodedAudio {
        &self.audio
    }
}

impl FrameSource for DecodedPcmSource {
    fn format(&self) -> AudioStreamFormat {
        AudioStreamFormat::pcm_i16(self.audio.sample_rate as f64, self.audio.channels as u32)
    }

    fn read_frames(&mut self, out: &mut [i16]) -> usize {
        let channels = self.audio.channels as usize;
        if channels == 0 {
            return 0;
        }
        let want_frames = out.len() / channels;
        let remaining = self.audio.frames().saturating_sub(self.cursor_frames);
        let frames = want_frames.min(remaining);
        if frames == 0 {
            return 0;
        }
        let start = self.cursor_frames * channels;
        let end = start + frames * channels;
        out[..frames * channels].copy_from_slice(&self.audio.samples[start..end]);
        self.cursor_frames += frames;
        frames
    }

    fn frames_remaining(&self) -> Option<usize> {
        Some(self.audio.frames().saturating_sub(self.cursor_frames))
    }
}

/// What one `offline_render` call did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OfflineRenderOutcome {
    /// Frames actually written to the buffer. Less than the
    /// requested count only at end of stream.
    pub frames_rendered: u32,
    /// True when the source is exhausted: this render hit the
    /// end (possibly with a partial buffer) or a previous one
    /// already did. Renders after end of stream return 0 frames
    /// with this set, without error.
    pub end_of_stream: bool,
}

struct AudioQueue {
    buffers: VecDeque<Vec<i16>>,
    format: AudioStreamFormat,
    offline_format: Option<AudioStreamFormat>,
    source: Box<dyn FrameSource>,
    frames_rendered: u64,
    end_of_stream: bool,
    last_timestamp: AudioTimeStamp,
}

/// The table of live audio queues, keyed by the ids guests hold.
/// Ids are never reused: a disposed id stays a distinct typed
/// refusal, matching the system-sounds table's behavior.
#[derive(Default)]
pub struct AudioQueueTable {
    played: AudioPlayedLog,
    queues: HashMap<u32, AudioQueue>,
    disposed: HashSet<u32>,
    next_id: u32,
}

impl AudioQueueTable {
    pub fn new() -> Self {
        Self {
            played: AudioPlayedLog::new(),
            queues: HashMap::new(),
            disposed: HashSet::new(),
            next_id: 1,
        }
    }

    fn queue(&self, id: u32) -> Result<&AudioQueue> {
        if let Some(q) = self.queues.get(&id) {
            Ok(q)
        } else if self.disposed.contains(&id) {
            Err(AudioQueueError::DisposedQueueId(id))
        } else {
            Err(AudioQueueError::UnknownQueueId(id))
        }
    }

    fn queue_mut(&mut self, id: u32) -> Result<&mut AudioQueue> {
        if self.disposed.contains(&id) {
            return Err(AudioQueueError::DisposedQueueId(id));
        }
        self.queues
            .get_mut(&id)
            .ok_or(AudioQueueError::UnknownQueueId(id))
    }

    /// `AudioQueueNewOutput`: create an output queue with the
    /// given format. The guest's output callback is represented
    /// by `source`, the frame pull the offline path renders
    /// from; realtime callback delivery is out of scope (see the
    /// module docs).
    pub fn new_output(
        &mut self,
        format: AudioStreamFormat,
        source: Box<dyn FrameSource>,
    ) -> Result<u32> {
        format.validate()?;
        let id = self.next_id;
        self.next_id += 1;
        self.queues.insert(
            id,
            AudioQueue {
                buffers: VecDeque::new(),
                format,
                offline_format: None,
                source,
                frames_rendered: 0,
                end_of_stream: false,
                last_timestamp: AudioTimeStamp::default(),
            },
        );
        Ok(id)
    }

    /// `AudioQueueSetOfflineRenderFormat`: set the format offline
    /// renders write. The render format must agree with the queue
    /// format on sample rate, channel count, bits per channel,
    /// and float-vs-integer; the interleaved flag may differ,
    /// since both layouts are written. The format must also be
    /// renderable (16-bit integer PCM). Setting the format again
    /// replaces it; frames already rendered stay rendered.
    pub fn set_offline_render_format(&mut self, id: u32, format: AudioStreamFormat) -> Result<()> {
        format.validate()?;
        let queue_format = self.queue(id)?.format;
        if format.sample_rate != queue_format.sample_rate {
            return Err(AudioQueueError::FormatMismatch {
                field: "sample_rate",
                queue: queue_format.sample_rate.to_string(),
                render: format.sample_rate.to_string(),
            });
        }
        if format.channels != queue_format.channels {
            return Err(AudioQueueError::FormatMismatch {
                field: "channels",
                queue: queue_format.channels.to_string(),
                render: format.channels.to_string(),
            });
        }
        if format.bits_per_channel != queue_format.bits_per_channel {
            return Err(AudioQueueError::FormatMismatch {
                field: "bits_per_channel",
                queue: queue_format.bits_per_channel.to_string(),
                render: format.bits_per_channel.to_string(),
            });
        }
        if format.is_float != queue_format.is_float {
            return Err(AudioQueueError::FormatMismatch {
                field: "is_float",
                queue: queue_format.is_float.to_string(),
                render: format.is_float.to_string(),
            });
        }
        format.check_renderable()?;
        self.queue_mut(id)?.offline_format = Some(format);
        Ok(())
    }

    /// `AudioQueueOfflineRender`: render up to `frames_requested`
    /// frames into `buffer`, pulling from the queue's decode
    /// source at the caller's pace. There is no realtime clock:
    /// this call returns as soon as the frames are written, and
    /// the next call continues where this one stopped.
    ///
    /// The buffer must hold `frames_requested` frames in the
    /// render format's layout. On a partial final render the
    /// unwritten tail of the requested span is zeroed, so the
    /// guest never reads stale samples past
    /// `frames_rendered`. Renders after end of stream return 0
    /// frames without error.
    pub fn offline_render(
        &mut self,
        id: u32,
        timestamp: &AudioTimeStamp,
        buffer: &mut [i16],
        frames_requested: u32,
    ) -> Result<OfflineRenderOutcome> {
        let queue = self.queue_mut(id)?;
        let render_format = queue
            .offline_format
            .ok_or(AudioQueueError::OfflineFormatNotSet(id))?;
        let channels = render_format.channels as usize;
        let needed_samples = frames_requested as usize * channels;
        if buffer.len() < needed_samples {
            return Err(AudioQueueError::BufferTooSmall {
                needed_samples,
                buffer_samples: buffer.len(),
            });
        }
        if frames_requested == 0 {
            queue.last_timestamp = *timestamp;
            return Ok(OfflineRenderOutcome {
                frames_rendered: 0,
                end_of_stream: queue.end_of_stream,
            });
        }
        if queue.end_of_stream {
            queue.last_timestamp = *timestamp;
            return Ok(OfflineRenderOutcome {
                frames_rendered: 0,
                end_of_stream: true,
            });
        }
        let source_format = queue.source.format();
        if source_format.sample_rate != render_format.sample_rate {
            return Err(AudioQueueError::SourceFormatMismatch {
                field: "sample_rate",
                source: source_format.sample_rate.to_string(),
                render: render_format.sample_rate.to_string(),
            });
        }
        if source_format.channels != render_format.channels {
            return Err(AudioQueueError::SourceFormatMismatch {
                field: "channels",
                source: source_format.channels.to_string(),
                render: render_format.channels.to_string(),
            });
        }
        // Pull interleaved frames from the source, then lay them
        // out per the render format. The source always produces
        // interleaved i16; planar output is a transpose of the
        // same samples, not a conversion.
        let mut pulled = vec![0i16; needed_samples];
        let frames = queue.source.read_frames(&mut pulled);
        if render_format.interleaved {
            buffer[..frames * channels].copy_from_slice(&pulled[..frames * channels]);
        } else {
            for frame in 0..frames {
                for ch in 0..channels {
                    buffer[ch * frames_requested as usize + frame] = pulled[frame * channels + ch];
                }
            }
        }
        // Zero the unwritten tail of the requested span. For the
        // planar layout the tail is per-channel; zeroing the
        // whole span first and writing only rendered frames
        // would be equivalent, so zero what was not written.
        if frames < frames_requested as usize {
            if render_format.interleaved {
                buffer[frames * channels..needed_samples].fill(0);
            } else {
                for ch in 0..channels {
                    let start = ch * frames_requested as usize + frames;
                    let end = (ch + 1) * frames_requested as usize;
                    buffer[start..end].fill(0);
                }
            }
        }
        let rendered_audible =
            frames > 0 && pulled[..frames * channels].iter().any(|v| *v != 0);
        queue.frames_rendered += frames as u64;
        if frames < frames_requested as usize {
            queue.end_of_stream = true;
        }
        queue.last_timestamp = *timestamp;
        let end_of_stream = queue.end_of_stream;
        if frames > 0 {
            self.played
                .record_audible(AudioPath::OfflineRenders, rendered_audible);
        }
        Ok(OfflineRenderOutcome {
            frames_rendered: frames as u32,
            end_of_stream,
        })
    }

    /// Enqueue one PCM buffer for playback on this queue
    /// (`AudioQueueEnqueueBuffer`). Returns buffers now queued.
    /// Playing is `play_buffer`; an enqueued buffer that never
    /// plays is not a played event.
    pub fn enqueue_buffer(&mut self, id: u32, samples: &[i16]) -> Result<usize> {
        if samples.is_empty() {
            return Err(AudioQueueError::EmptyBuffer);
        }
        let queue = self.queue_mut(id)?;
        queue.buffers.push_back(samples.to_vec());
        Ok(queue.buffers.len())
    }

    /// Play the oldest queued buffer into `sink`. Returns the
    /// frames played, or `None` when no buffer is queued. A
    /// played buffer is one audioqueue-buffers event, audible
    /// when it carries a nonzero sample.
    pub fn play_buffer(
        &mut self,
        id: u32,
        sink: &mut dyn AudioSink,
    ) -> Result<Option<usize>> {
        let queue = self.queue_mut(id)?;
        let Some(buffer) = queue.buffers.pop_front() else {
            return Ok(None);
        };
        let channels = queue.format.channels.max(1) as usize;
        let frames = buffer.len() / channels;
        sink.write(&buffer)?;
        self.played.record(AudioPath::AudioQueueBuffers, &buffer);
        Ok(Some(frames))
    }

    /// Buffers queued and not yet played on this queue.
    pub fn buffers_queued(&self, id: u32) -> Result<usize> {
        Ok(self.queue(id)?.buffers.len())
    }

    /// Audio-played summary for this table's renders and
    /// played buffers. The first call starts recording; later
    /// calls drain new events into running totals.
    pub fn played_summary(&mut self, route: &str, volume: f32) -> AudioPlayedSummary {
        self.played.summary(route, volume)
    }

    /// `AudioQueueDispose`: remove the queue. The id is not
    /// reused; later calls on it are `DisposedQueueId` refusals.
    pub fn dispose(&mut self, id: u32) -> Result<()> {
        if self.queues.remove(&id).is_some() {
            self.disposed.insert(id);
            Ok(())
        } else if self.disposed.contains(&id) {
            Err(AudioQueueError::DisposedQueueId(id))
        } else {
            Err(AudioQueueError::UnknownQueueId(id))
        }
    }

    pub fn queue_format(&self, id: u32) -> Result<AudioStreamFormat> {
        Ok(self.queue(id)?.format)
    }

    pub fn offline_format(&self, id: u32) -> Result<Option<AudioStreamFormat>> {
        Ok(self.queue(id)?.offline_format)
    }

    /// Total frames this queue has rendered since creation.
    pub fn frames_rendered(&self, id: u32) -> Result<u64> {
        Ok(self.queue(id)?.frames_rendered)
    }

    pub fn is_end_of_stream(&self, id: u32) -> Result<bool> {
        Ok(self.queue(id)?.end_of_stream)
    }

    /// Frames the source still holds, when it knows its length.
    pub fn frames_remaining(&self, id: u32) -> Result<Option<usize>> {
        Ok(self.queue(id)?.source.frames_remaining())
    }

    pub fn last_timestamp(&self, id: u32) -> Result<AudioTimeStamp> {
        Ok(self.queue(id)?.last_timestamp)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Same in-test WAV builder shape as system_sounds' fixtures:
    // generated here, nothing committed.
    fn wav_bytes(samples: &[i16], rate: u32, channels: u16) -> Vec<u8> {
        let data_bytes = (samples.len() * 2) as u32;
        let mut b = Vec::new();
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&(36 + data_bytes).to_le_bytes());
        b.extend_from_slice(b"WAVEfmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&channels.to_le_bytes());
        b.extend_from_slice(&rate.to_le_bytes());
        b.extend_from_slice(&(rate * channels as u32 * 2).to_le_bytes());
        b.extend_from_slice(&(channels * 2).to_le_bytes());
        b.extend_from_slice(&16u16.to_le_bytes());
        b.extend_from_slice(b"data");
        b.extend_from_slice(&data_bytes.to_le_bytes());
        for s in samples {
            b.extend_from_slice(&s.to_le_bytes());
        }
        b
    }

    /// Stereo fixture: 10 frames, L = frame*100, R = -(frame*100).
    fn stereo_fixture() -> Vec<u8> {
        let mut samples = Vec::new();
        for frame in 0..10i16 {
            samples.push(frame * 100);
            samples.push(-(frame * 100));
        }
        wav_bytes(&samples, 44100, 2)
    }

    fn queue_with_fixture(table: &mut AudioQueueTable) -> u32 {
        let source = DecodedPcmSource::from_sound_bytes(&stereo_fixture()).unwrap();
        let id = table
            .new_output(AudioStreamFormat::pcm_i16(44100.0, 2), Box::new(source))
            .unwrap();
        table
            .set_offline_render_format(id, AudioStreamFormat::pcm_i16(44100.0, 2))
            .unwrap();
        id
    }

    #[test]
    fn render_exact_frames_with_decoder_sample_values() {
        let bytes = stereo_fixture();
        let expected = decode_sound_bytes(&bytes).unwrap();
        let mut table = AudioQueueTable::new();
        let id = queue_with_fixture(&mut table);
        assert_eq!(table.frames_remaining(id).unwrap(), Some(10));

        let mut buffer = vec![777i16; 8];
        let out = table
            .offline_render(id, &AudioTimeStamp::at_sample(0.0), &mut buffer, 4)
            .unwrap();
        assert_eq!(out.frames_rendered, 4);
        assert!(!out.end_of_stream);
        // The rendered samples are the decoder's samples, exactly.
        assert_eq!(buffer, expected.samples[0..8]);

        // The next render continues where the first stopped.
        let mut buffer = vec![777i16; 8];
        let out = table
            .offline_render(id, &AudioTimeStamp::at_sample(4.0), &mut buffer, 4)
            .unwrap();
        assert_eq!(out.frames_rendered, 4);
        assert_eq!(buffer, expected.samples[8..16]);
        assert_eq!(table.frames_rendered(id).unwrap(), 8);
        assert_eq!(table.frames_remaining(id).unwrap(), Some(2));
        assert_eq!(
            table.last_timestamp(id).unwrap(),
            AudioTimeStamp::at_sample(4.0)
        );
    }

    #[test]
    fn partial_final_buffer_then_eos_returns_zero() {
        let expected = decode_sound_bytes(&stereo_fixture()).unwrap();
        let mut table = AudioQueueTable::new();
        let id = queue_with_fixture(&mut table);

        // Ask for more frames than the source holds: 10 rendered,
        // the tail of the requested span zeroed, EOS reported.
        let mut buffer = vec![777i16; 32];
        let out = table
            .offline_render(id, &AudioTimeStamp::at_sample(0.0), &mut buffer, 16)
            .unwrap();
        assert_eq!(out.frames_rendered, 10);
        assert!(out.end_of_stream);
        assert_eq!(buffer[0..20], expected.samples[0..20]);
        assert!(buffer[20..32].iter().all(|&s| s == 0));
        assert!(table.is_end_of_stream(id).unwrap());

        // Renders after EOS return 0 frames without error.
        let mut buffer = vec![777i16; 8];
        let out = table
            .offline_render(id, &AudioTimeStamp::at_sample(10.0), &mut buffer, 4)
            .unwrap();
        assert_eq!(out.frames_rendered, 0);
        assert!(out.end_of_stream);
        assert_eq!(table.frames_rendered(id).unwrap(), 10);
    }

    #[test]
    fn exact_final_render_is_not_eos_until_next_pull() {
        // Rendering exactly the remaining frames is a full
        // render; EOS surfaces on the following pull, which
        // returns 0. (The source reports a short read only when
        // asked past its end.)
        let mut table = AudioQueueTable::new();
        let id = queue_with_fixture(&mut table);
        let mut buffer = vec![0i16; 20];
        let out = table
            .offline_render(id, &AudioTimeStamp::at_sample(0.0), &mut buffer, 10)
            .unwrap();
        assert_eq!(out.frames_rendered, 10);
        assert!(!out.end_of_stream);
        let mut buffer = vec![0i16; 4];
        let out = table
            .offline_render(id, &AudioTimeStamp::at_sample(10.0), &mut buffer, 2)
            .unwrap();
        assert_eq!(out.frames_rendered, 0);
        assert!(out.end_of_stream);
    }

    #[test]
    fn render_before_offline_format_is_typed_refusal() {
        let mut table = AudioQueueTable::new();
        let source = DecodedPcmSource::from_sound_bytes(&stereo_fixture()).unwrap();
        let id = table
            .new_output(AudioStreamFormat::pcm_i16(44100.0, 2), Box::new(source))
            .unwrap();
        let mut buffer = vec![0i16; 8];
        let err = table
            .offline_render(id, &AudioTimeStamp::at_sample(0.0), &mut buffer, 4)
            .unwrap_err();
        assert_eq!(err, AudioQueueError::OfflineFormatNotSet(id));
        // The refusal consumed nothing: set the format and the
        // first frames are still there.
        table
            .set_offline_render_format(id, AudioStreamFormat::pcm_i16(44100.0, 2))
            .unwrap();
        let out = table
            .offline_render(id, &AudioTimeStamp::at_sample(0.0), &mut buffer, 4)
            .unwrap();
        assert_eq!(out.frames_rendered, 4);
        assert_eq!(buffer[0..4], [0, 0, 100, -100]);
    }

    #[test]
    fn format_mismatch_and_unknown_queue_are_typed_refusals() {
        let mut table = AudioQueueTable::new();
        let id = queue_with_fixture(&mut table);

        // Channel count disagreeing with the queue format.
        let err = table
            .set_offline_render_format(id, AudioStreamFormat::pcm_i16(44100.0, 1))
            .unwrap_err();
        assert!(matches!(
            err,
            AudioQueueError::FormatMismatch {
                field: "channels",
                ..
            }
        ));
        // Sample rate disagreeing with the queue format.
        let err = table
            .set_offline_render_format(id, AudioStreamFormat::pcm_i16(22050.0, 2))
            .unwrap_err();
        assert!(matches!(
            err,
            AudioQueueError::FormatMismatch {
                field: "sample_rate",
                ..
            }
        ));
        // The failed sets left the good format in place.
        assert_eq!(
            table.offline_format(id).unwrap(),
            Some(AudioStreamFormat::pcm_i16(44100.0, 2))
        );

        // Unknown and disposed ids are distinct refusals.
        let mut buffer = vec![0i16; 4];
        assert_eq!(
            table
                .offline_render(999, &AudioTimeStamp::default(), &mut buffer, 2)
                .unwrap_err(),
            AudioQueueError::UnknownQueueId(999)
        );
        table.dispose(id).unwrap();
        assert_eq!(
            table
                .offline_render(id, &AudioTimeStamp::default(), &mut buffer, 2)
                .unwrap_err(),
            AudioQueueError::DisposedQueueId(id)
        );
        assert_eq!(
            table.dispose(id).unwrap_err(),
            AudioQueueError::DisposedQueueId(id)
        );
        assert_eq!(
            table.dispose(999).unwrap_err(),
            AudioQueueError::UnknownQueueId(999)
        );
    }

    #[test]
    fn two_queues_render_independently() {
        let mut table = AudioQueueTable::new();
        let a = queue_with_fixture(&mut table);
        // Second queue: mono fixture at a different rate.
        let mono_samples: Vec<i16> = (0..6).map(|i| 1000 + i * 10).collect();
        let mono_bytes = wav_bytes(&mono_samples, 22050, 1);
        let source = DecodedPcmSource::from_sound_bytes(&mono_bytes).unwrap();
        let b = table
            .new_output(AudioStreamFormat::pcm_i16(22050.0, 1), Box::new(source))
            .unwrap();
        table
            .set_offline_render_format(b, AudioStreamFormat::pcm_i16(22050.0, 1))
            .unwrap();
        assert_ne!(a, b);

        // Interleave renders; each queue keeps its own cursor.
        let mut buf_a = vec![0i16; 6];
        let out = table
            .offline_render(a, &AudioTimeStamp::at_sample(0.0), &mut buf_a, 3)
            .unwrap();
        assert_eq!(out.frames_rendered, 3);
        assert_eq!(buf_a, [0, 0, 100, -100, 200, -200]);

        let mut buf_b = vec![0i16; 2];
        let out = table
            .offline_render(b, &AudioTimeStamp::at_sample(0.0), &mut buf_b, 2)
            .unwrap();
        assert_eq!(out.frames_rendered, 2);
        assert_eq!(buf_b, [1000, 1010]);

        let mut buf_a = vec![0i16; 6];
        table
            .offline_render(a, &AudioTimeStamp::at_sample(3.0), &mut buf_a, 3)
            .unwrap();
        assert_eq!(buf_a, [300, -300, 400, -400, 500, -500]);

        let mut buf_b = vec![0i16; 4];
        table
            .offline_render(b, &AudioTimeStamp::at_sample(2.0), &mut buf_b, 4)
            .unwrap();
        assert_eq!(buf_b, [1020, 1030, 1040, 1050]);

        assert_eq!(table.frames_rendered(a).unwrap(), 6);
        assert_eq!(table.frames_rendered(b).unwrap(), 6);
        assert_eq!(table.frames_remaining(a).unwrap(), Some(4));
        assert_eq!(table.frames_remaining(b).unwrap(), Some(0));

        // Disposing one queue leaves the other rendering.
        table.dispose(b).unwrap();
        let mut buf_a = vec![0i16; 8];
        let out = table
            .offline_render(a, &AudioTimeStamp::at_sample(6.0), &mut buf_a, 4)
            .unwrap();
        assert_eq!(out.frames_rendered, 4);
        assert_eq!(buf_a, [600, -600, 700, -700, 800, -800, 900, -900]);
    }

    #[test]
    fn planar_render_format_writes_channel_major_layout() {
        let mut table = AudioQueueTable::new();
        let source = DecodedPcmSource::from_sound_bytes(&stereo_fixture()).unwrap();
        let id = table
            .new_output(AudioStreamFormat::pcm_i16(44100.0, 2), Box::new(source))
            .unwrap();
        let mut planar = AudioStreamFormat::pcm_i16(44100.0, 2);
        planar.interleaved = false;
        table.set_offline_render_format(id, planar).unwrap();

        let mut buffer = vec![777i16; 12];
        let out = table
            .offline_render(id, &AudioTimeStamp::at_sample(0.0), &mut buffer, 6)
            .unwrap();
        assert_eq!(out.frames_rendered, 6);
        // Channel-major: all L frames, then all R frames.
        assert_eq!(
            buffer,
            [0, 100, 200, 300, 400, 500, 0, -100, -200, -300, -400, -500]
        );

        // Partial planar render zeroes each channel's tail.
        let mut buffer = vec![777i16; 12];
        let out = table
            .offline_render(id, &AudioTimeStamp::at_sample(6.0), &mut buffer, 6)
            .unwrap();
        assert_eq!(out.frames_rendered, 4);
        assert!(out.end_of_stream);
        assert_eq!(
            buffer,
            [600, 700, 800, 900, 0, 0, -600, -700, -800, -900, 0, 0]
        );
    }

    #[test]
    fn buffer_too_small_and_zero_frame_request() {
        let mut table = AudioQueueTable::new();
        let id = queue_with_fixture(&mut table);
        let mut small = vec![0i16; 4];
        let err = table
            .offline_render(id, &AudioTimeStamp::at_sample(0.0), &mut small, 4)
            .unwrap_err();
        assert_eq!(
            err,
            AudioQueueError::BufferTooSmall {
                needed_samples: 8,
                buffer_samples: 4,
            }
        );
        // Nothing was consumed by the refused render.
        assert_eq!(table.frames_rendered(id).unwrap(), 0);
        assert_eq!(table.frames_remaining(id).unwrap(), Some(10));

        // A zero-frame request succeeds and consumes nothing.
        let mut empty: Vec<i16> = Vec::new();
        let out = table
            .offline_render(id, &AudioTimeStamp::at_sample(0.0), &mut empty, 0)
            .unwrap();
        assert_eq!(out.frames_rendered, 0);
        assert!(!out.end_of_stream);
        assert_eq!(table.frames_remaining(id).unwrap(), Some(10));
    }

    #[test]
    fn source_format_mismatch_refuses_without_consuming() {
        // Queue and render format agree (44100 stereo) but the
        // source decodes to 22050 mono: rendering would need a
        // conversion this core does not perform.
        let mut table = AudioQueueTable::new();
        let mono_bytes = wav_bytes(&[10, 20, 30], 22050, 1);
        let source = DecodedPcmSource::from_sound_bytes(&mono_bytes).unwrap();
        let id = table
            .new_output(AudioStreamFormat::pcm_i16(44100.0, 2), Box::new(source))
            .unwrap();
        table
            .set_offline_render_format(id, AudioStreamFormat::pcm_i16(44100.0, 2))
            .unwrap();
        let mut buffer = vec![0i16; 8];
        let err = table
            .offline_render(id, &AudioTimeStamp::at_sample(0.0), &mut buffer, 4)
            .unwrap_err();
        assert!(matches!(
            err,
            AudioQueueError::SourceFormatMismatch {
                field: "sample_rate",
                ..
            }
        ));
        assert_eq!(table.frames_rendered(id).unwrap(), 0);
        assert_eq!(table.frames_remaining(id).unwrap(), Some(3));
    }

    #[test]
    fn queue_creation_and_render_format_validation() {
        let mut table = AudioQueueTable::new();
        let source = DecodedPcmSource::from_sound_bytes(&stereo_fixture()).unwrap();
        assert!(matches!(
            table.new_output(AudioStreamFormat::pcm_i16(0.0, 2), Box::new(source)),
            Err(AudioQueueError::InvalidSampleRate(_))
        ));
        let source = DecodedPcmSource::from_sound_bytes(&stereo_fixture()).unwrap();
        assert!(matches!(
            table.new_output(AudioStreamFormat::pcm_i16(44100.0, 0), Box::new(source)),
            Err(AudioQueueError::InvalidChannels(0))
        ));

        // A 32-bit float queue is creatable, but its render
        // format is not renderable by this core.
        let source = DecodedPcmSource::from_sound_bytes(&stereo_fixture()).unwrap();
        let float_format = AudioStreamFormat {
            sample_rate: 44100.0,
            channels: 2,
            bits_per_channel: 32,
            is_float: true,
            interleaved: true,
        };
        let id = table.new_output(float_format, Box::new(source)).unwrap();
        assert!(matches!(
            table.set_offline_render_format(id, float_format),
            Err(AudioQueueError::UnsupportedRenderFormat(_))
        ));
        assert_eq!(table.offline_format(id).unwrap(), None);

        // 24-bit integer: same refusal, different reason.
        let source = DecodedPcmSource::from_sound_bytes(&stereo_fixture()).unwrap();
        let fmt24 = AudioStreamFormat {
            bits_per_channel: 24,
            ..AudioStreamFormat::pcm_i16(44100.0, 2)
        };
        let id = table.new_output(fmt24, Box::new(source)).unwrap();
        assert!(matches!(
            table.set_offline_render_format(id, fmt24),
            Err(AudioQueueError::UnsupportedRenderFormat(_))
        ));

        // Bytes-per-frame derivation agrees with the stored facts.
        assert_eq!(AudioStreamFormat::pcm_i16(44100.0, 2).bytes_per_frame(), 4);
        assert_eq!(float_format.bytes_per_frame(), 8);
    }

    #[test]
    fn undecodable_source_bytes_are_a_typed_refusal() {
        let err = DecodedPcmSource::from_sound_bytes(b"not audio at all").unwrap_err();
        assert!(matches!(err, AudioQueueError::Decode(_)));
    }
}
