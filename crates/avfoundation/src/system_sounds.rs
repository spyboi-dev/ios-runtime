//! AudioServices system sounds: create, play, dispose, completion,
//! plus the AudioSession route properties guests read at setup.
//!
//! Semantics (PortQuarry round 18 oracle, behavior only): a created
//! system sound loads the app's own CAF/WAV/AIFF file and plays it;
//! a registered completion fires when the sound ends; removing the
//! completion or disposing the sound forgets it. Route properties
//! answer as a phone with nothing plugged in: 'rout' is "Speaker",
//! 'crar' lists the built-in microphone as input and the speaker
//! as output.
//!
//! Playback time follows this crate's clock model: `play` writes the
//! decoded PCM into the caller's sink and schedules the end at
//! `now + frames / sample_rate`; `advance` moves the clock and
//! fires due completions exactly once per play.

use crate::audio_output::{AudioOutputError, AudioSink};
use crate::audio_played::{AudioPath, AudioPlayedLog, AudioPlayedSummary};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::Path;

#[derive(Debug, PartialEq)]
pub enum SystemSoundError {
    /// No sound was ever created with this id.
    UnknownSoundId(u32),
    /// The id existed but was disposed.
    DisposedSoundId(u32),
    /// Container not recognized (not WAV, AIFF, or CAF).
    UnsupportedFormat(String),
    /// Container recognized, codec inside it is not plain PCM.
    UnsupportedCodec(String),
    /// File ends before a declared chunk does.
    Truncated(String),
    /// Structurally invalid data for its container.
    InvalidData(String),
    /// Decoded to zero frames.
    EmptyAudio,
    InvalidSampleRate(u32),
    InvalidChannels(u16),
    /// AudioSession property fourcc this surface does not answer.
    UnsupportedProperty(u32),
    Io(String),
    Output(AudioOutputError),
}

impl fmt::Display for SystemSoundError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownSoundId(id) => write!(f, "unknown system sound id {id}"),
            Self::DisposedSoundId(id) => write!(f, "system sound id {id} was disposed"),
            Self::UnsupportedFormat(m) => write!(f, "unsupported sound format: {m}"),
            Self::UnsupportedCodec(m) => write!(f, "unsupported sound codec: {m}"),
            Self::Truncated(m) => write!(f, "truncated sound file: {m}"),
            Self::InvalidData(m) => write!(f, "invalid sound file: {m}"),
            Self::EmptyAudio => write!(f, "sound file decodes to zero frames"),
            Self::InvalidSampleRate(r) => write!(f, "invalid sample rate {r}"),
            Self::InvalidChannels(c) => write!(f, "invalid channel count {c}"),
            Self::UnsupportedProperty(p) => {
                write!(f, "unsupported audio session property '{}'", fourcc_str(*p))
            }
            Self::Io(m) => write!(f, "sound file io error: {m}"),
            Self::Output(e) => write!(f, "audio output error: {e}"),
        }
    }
}

impl std::error::Error for SystemSoundError {}

impl From<AudioOutputError> for SystemSoundError {
    fn from(e: AudioOutputError) -> Self {
        Self::Output(e)
    }
}

type Result<T> = std::result::Result<T, SystemSoundError>;

/// Pack a four-character code the way AudioSession property ids are
/// written in guest code ('rout', 'crar').
pub const fn fourcc(code: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*code)
}

fn fourcc_str(code: u32) -> String {
    String::from_utf8_lossy(&code.to_be_bytes()).into_owned()
}

/// kAudioSessionProperty_AudioRoute.
pub const PROPERTY_AUDIO_ROUTE: u32 = fourcc(b"rout");
/// kAudioSessionProperty_CurrentHardwareRoute.
pub const PROPERTY_CURRENT_HARDWARE_ROUTE: u32 = fourcc(b"crar");

/// Decoded interleaved i16 PCM with its format facts.
#[derive(Debug, Clone, PartialEq)]
pub struct DecodedAudio {
    pub samples: Vec<i16>,
    pub sample_rate: u32,
    pub channels: u16,
}

impl DecodedAudio {
    pub fn frames(&self) -> usize {
        if self.channels == 0 {
            0
        } else {
            self.samples.len() / self.channels as usize
        }
    }

    pub fn duration(&self) -> f64 {
        if self.sample_rate == 0 {
            0.0
        } else {
            self.frames() as f64 / self.sample_rate as f64
        }
    }

    pub fn peak(&self) -> i16 {
        self.samples
            .iter()
            .map(|s| s.unsigned_abs())
            .max()
            .unwrap_or(0) as i16
    }

    fn validate(self) -> Result<Self> {
        if self.sample_rate == 0 {
            return Err(SystemSoundError::InvalidSampleRate(self.sample_rate));
        }
        if self.channels == 0 {
            return Err(SystemSoundError::InvalidChannels(self.channels));
        }
        if self.frames() == 0 {
            return Err(SystemSoundError::EmptyAudio);
        }
        Ok(self)
    }
}

// ---------------------------------------------------------------------
// PCM sample conversion helpers
// ---------------------------------------------------------------------

fn le_i16(b: &[u8]) -> i16 {
    i16::from_le_bytes([b[0], b[1]])
}
fn be_i16(b: &[u8]) -> i16 {
    i16::from_be_bytes([b[0], b[1]])
}

/// Convert one packed integer sample of `bits` width to i16.
fn int_to_i16(raw: &[u8], bits: u16, big_endian: bool, signed: bool) -> i16 {
    match bits {
        8 => {
            if signed {
                (raw[0] as i8 as i32 * 256) as i16
            } else {
                ((raw[0] as i32 - 128) * 256) as i16
            }
        }
        16 => {
            if big_endian {
                be_i16(raw)
            } else {
                le_i16(raw)
            }
        }
        24 => {
            let v = if big_endian {
                ((raw[0] as i32) << 16) | ((raw[1] as i32) << 8) | raw[2] as i32
            } else {
                ((raw[2] as i32) << 16) | ((raw[1] as i32) << 8) | raw[0] as i32
            };
            let v = if v & 0x80_0000 != 0 {
                v - 0x100_0000
            } else {
                v
            };
            (v >> 8) as i16
        }
        32 => {
            let v = if big_endian {
                i32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]])
            } else {
                i32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]])
            };
            (v >> 16) as i16
        }
        _ => 0,
    }
}

fn float_to_i16(v: f64) -> i16 {
    (v.clamp(-1.0, 1.0) * i16::MAX as f64).round() as i16
}

/// Decode packed interleaved PCM bytes to i16 samples.
fn decode_packed_pcm(
    data: &[u8],
    bits: u16,
    big_endian: bool,
    signed: bool,
    is_float: bool,
    format_name: &str,
) -> Result<Vec<i16>> {
    let bytes_per = match bits {
        8 => 1,
        16 => 2,
        24 => 3,
        32 => 4,
        64 if is_float => 8,
        _ => {
            return Err(SystemSoundError::UnsupportedCodec(format!(
                "{format_name} {bits}-bit samples"
            )))
        }
    };
    let count = data.len() / bytes_per;
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let raw = &data[i * bytes_per..(i + 1) * bytes_per];
        let v = if is_float {
            match bits {
                32 => {
                    let v = if big_endian {
                        f32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]])
                    } else {
                        f32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]])
                    };
                    float_to_i16(v as f64)
                }
                64 => {
                    let v = if big_endian {
                        f64::from_be_bytes(raw.try_into().unwrap())
                    } else {
                        f64::from_le_bytes(raw.try_into().unwrap())
                    };
                    float_to_i16(v)
                }
                _ => {
                    return Err(SystemSoundError::UnsupportedCodec(format!(
                        "{format_name} {bits}-bit float samples"
                    )))
                }
            }
        } else {
            int_to_i16(raw, bits, big_endian, signed)
        };
        out.push(v);
    }
    Ok(out)
}

// ---------------------------------------------------------------------
// WAV (RIFF)
// ---------------------------------------------------------------------

fn decode_wav(bytes: &[u8]) -> Result<DecodedAudio> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(SystemSoundError::UnsupportedFormat("not RIFF/WAVE".into()));
    }
    let mut pos = 12usize;
    let mut fmt: Option<(u16, u16, u32, u16)> = None; // format, channels, rate, bits
    let mut data: Option<&[u8]> = None;
    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let size = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().unwrap()) as usize;
        let start = pos + 8;
        if start + size > bytes.len() {
            return Err(SystemSoundError::Truncated(format!(
                "chunk '{}' declares {size} bytes past end of file",
                String::from_utf8_lossy(id)
            )));
        }
        let chunk = &bytes[start..start + size];
        match id {
            b"fmt " => {
                if chunk.len() < 16 {
                    return Err(SystemSoundError::InvalidData("fmt chunk too short".into()));
                }
                let mut format = u16::from_le_bytes([chunk[0], chunk[1]]);
                let channels = u16::from_le_bytes([chunk[2], chunk[3]]);
                let rate = u32::from_le_bytes(chunk[4..8].try_into().unwrap());
                let bits = u16::from_le_bytes([chunk[14], chunk[15]]);
                if format == 0xFFFE {
                    // WAVE_FORMAT_EXTENSIBLE: SubFormat GUID starts at
                    // offset 24; its first two bytes are the real tag.
                    if chunk.len() < 26 {
                        return Err(SystemSoundError::InvalidData(
                            "extensible fmt chunk too short".into(),
                        ));
                    }
                    format = u16::from_le_bytes([chunk[24], chunk[25]]);
                }
                fmt = Some((format, channels, rate, bits));
            }
            b"data" => data = Some(chunk),
            _ => {}
        }
        pos = start + size + (size & 1); // chunks are word-aligned
    }
    let (format, channels, rate, bits) =
        fmt.ok_or_else(|| SystemSoundError::InvalidData("no fmt chunk".into()))?;
    let data = data.ok_or_else(|| SystemSoundError::InvalidData("no data chunk".into()))?;
    let (is_float, signed) = match format {
        1 => (false, bits != 8), // PCM: 8-bit is unsigned, wider is signed
        3 => (true, true),       // IEEE float
        other => {
            return Err(SystemSoundError::UnsupportedCodec(format!(
                "WAV format tag {other}"
            )))
        }
    };
    let samples = decode_packed_pcm(data, bits, false, signed, is_float, "WAV")?;
    DecodedAudio {
        samples,
        sample_rate: rate,
        channels,
    }
    .validate()
}

// ---------------------------------------------------------------------
// AIFF / AIFC (FORM)
// ---------------------------------------------------------------------

/// Decode an 80-bit IEEE extended float (AIFF sample rate) to f64.
fn extended80_to_f64(b: &[u8]) -> f64 {
    if b.len() < 10 {
        return 0.0;
    }
    let sign = if b[0] & 0x80 != 0 { -1.0 } else { 1.0 };
    let exponent = (((b[0] & 0x7F) as i32) << 8) | b[1] as i32;
    let mantissa = u64::from_be_bytes(b[2..10].try_into().unwrap());
    if exponent == 0 {
        return 0.0;
    }
    // value = mantissa / 2^63 * 2^(exponent - 16383)
    sign * (mantissa as f64 / 9_223_372_036_854_775_808.0) * 2f64.powi(exponent - 16383)
}

fn decode_aiff(bytes: &[u8]) -> Result<DecodedAudio> {
    if bytes.len() < 12 || &bytes[0..4] != b"FORM" {
        return Err(SystemSoundError::UnsupportedFormat("not FORM".into()));
    }
    let form_type = &bytes[8..12];
    let is_aifc = match form_type {
        b"AIFF" => false,
        b"AIFC" => true,
        other => {
            return Err(SystemSoundError::UnsupportedFormat(format!(
                "FORM type '{}'",
                String::from_utf8_lossy(other)
            )))
        }
    };
    let mut pos = 12usize;
    let mut comm: Option<(u16, u32, u16, f64, [u8; 4])> = None;
    let mut ssnd: Option<&[u8]> = None;
    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let size = u32::from_be_bytes(bytes[pos + 4..pos + 8].try_into().unwrap()) as usize;
        let start = pos + 8;
        if start + size > bytes.len() {
            return Err(SystemSoundError::Truncated(format!(
                "chunk '{}' declares {size} bytes past end of file",
                String::from_utf8_lossy(id)
            )));
        }
        let chunk = &bytes[start..start + size];
        match id {
            b"COMM" => {
                if chunk.len() < 18 {
                    return Err(SystemSoundError::InvalidData("COMM chunk too short".into()));
                }
                let channels = be_i16(&chunk[0..2]) as u16;
                let frames = u32::from_be_bytes(chunk[2..6].try_into().unwrap());
                let bits = be_i16(&chunk[6..8]) as u16;
                let rate = extended80_to_f64(&chunk[8..18]);
                let mut compression = *b"NONE";
                if is_aifc {
                    if chunk.len() < 22 {
                        return Err(SystemSoundError::InvalidData(
                            "AIFC COMM chunk too short".into(),
                        ));
                    }
                    compression = chunk[18..22].try_into().unwrap();
                }
                comm = Some((channels, frames, bits, rate, compression));
            }
            b"SSND" => {
                if chunk.len() < 8 {
                    return Err(SystemSoundError::InvalidData("SSND chunk too short".into()));
                }
                let offset = u32::from_be_bytes(chunk[0..4].try_into().unwrap()) as usize;
                if 8 + offset > chunk.len() {
                    return Err(SystemSoundError::Truncated(
                        "SSND offset past end of chunk".into(),
                    ));
                }
                ssnd = Some(&chunk[8 + offset..]);
            }
            _ => {}
        }
        pos = start + size + (size & 1);
    }
    let (channels, frames, bits, rate, compression) =
        comm.ok_or_else(|| SystemSoundError::InvalidData("no COMM chunk".into()))?;
    let data = ssnd.ok_or_else(|| SystemSoundError::InvalidData("no SSND chunk".into()))?;
    let (big_endian, is_float) = match &compression {
        b"NONE" | b"twos" => (true, false),
        b"sowt" => (false, false),
        b"fl32" | b"FL32" => (true, true),
        b"fl64" | b"FL64" => (true, true),
        other => {
            return Err(SystemSoundError::UnsupportedCodec(format!(
                "AIFF compression '{}'",
                String::from_utf8_lossy(other)
            )))
        }
    };
    let bits = if is_float && bits == 0 { 32 } else { bits };
    let mut samples = decode_packed_pcm(data, bits, big_endian, true, is_float, "AIFF")?;
    // COMM declares the frame count; trailing pad bytes are not audio.
    let declared = frames as usize * channels as usize;
    if samples.len() > declared {
        samples.truncate(declared);
    }
    DecodedAudio {
        samples,
        sample_rate: rate.round() as u32,
        channels,
    }
    .validate()
}

// ---------------------------------------------------------------------
// CAF (caff)
// ---------------------------------------------------------------------

fn decode_caf(bytes: &[u8]) -> Result<DecodedAudio> {
    if bytes.len() < 8 || &bytes[0..4] != b"caff" {
        return Err(SystemSoundError::UnsupportedFormat("not caff".into()));
    }
    let mut pos = 8usize;
    let mut desc: Option<(f64, [u8; 4], u32, u32, u32)> = None; // rate, format, flags, channels, bits
    let mut data: Option<&[u8]> = None;
    while pos + 12 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let size = i64::from_be_bytes(bytes[pos + 4..pos + 12].try_into().unwrap());
        let start = pos + 12;
        let chunk: &[u8] = if size < 0 {
            // -1: chunk runs to end of file (streaming data chunk).
            &bytes[start..]
        } else {
            let size = size as usize;
            if start + size > bytes.len() {
                return Err(SystemSoundError::Truncated(format!(
                    "chunk '{}' declares {size} bytes past end of file",
                    String::from_utf8_lossy(id)
                )));
            }
            &bytes[start..start + size]
        };
        match id {
            b"desc" => {
                if chunk.len() < 32 {
                    return Err(SystemSoundError::InvalidData("desc chunk too short".into()));
                }
                let rate = f64::from_be_bytes(chunk[0..8].try_into().unwrap());
                let format: [u8; 4] = chunk[8..12].try_into().unwrap();
                let flags = u32::from_be_bytes(chunk[12..16].try_into().unwrap());
                let channels = u32::from_be_bytes(chunk[24..28].try_into().unwrap());
                let bits = u32::from_be_bytes(chunk[28..32].try_into().unwrap());
                desc = Some((rate, format, flags, channels, bits));
            }
            b"data" => {
                if chunk.len() < 4 {
                    return Err(SystemSoundError::InvalidData("data chunk too short".into()));
                }
                data = Some(&chunk[4..]); // skip edit count
            }
            _ => {}
        }
        if size < 0 {
            break;
        }
        pos = start + size as usize;
    }
    let (rate, format, flags, channels, bits) =
        desc.ok_or_else(|| SystemSoundError::InvalidData("no desc chunk".into()))?;
    let data = data.ok_or_else(|| SystemSoundError::InvalidData("no data chunk".into()))?;
    if &format != b"lpcm" {
        return Err(SystemSoundError::UnsupportedCodec(format!(
            "CAF format '{}'",
            String::from_utf8_lossy(&format)
        )));
    }
    // AudioFormatFlags for lpcm.
    const IS_FLOAT: u32 = 1;
    const IS_BIG_ENDIAN: u32 = 2;
    const IS_SIGNED_INTEGER: u32 = 4;
    const IS_NON_INTERLEAVED: u32 = 32;
    if flags & IS_NON_INTERLEAVED != 0 {
        return Err(SystemSoundError::UnsupportedCodec(
            "CAF non-interleaved lpcm".into(),
        ));
    }
    let samples = decode_packed_pcm(
        data,
        bits as u16,
        flags & IS_BIG_ENDIAN != 0,
        flags & IS_SIGNED_INTEGER != 0 || bits != 8,
        flags & IS_FLOAT != 0,
        "CAF",
    )?;
    DecodedAudio {
        samples,
        sample_rate: rate.round() as u32,
        channels: channels as u16,
    }
    .validate()
}

/// Decode a sound file's bytes by container signature: RIFF/WAVE,
/// FORM AIFF/AIFC, or caff. Anything else is a typed refusal.
pub fn decode_sound_bytes(bytes: &[u8]) -> Result<DecodedAudio> {
    if bytes.len() >= 4 && &bytes[0..4] == b"RIFF" {
        decode_wav(bytes)
    } else if bytes.len() >= 4 && &bytes[0..4] == b"FORM" {
        decode_aiff(bytes)
    } else if bytes.len() >= 4 && &bytes[0..4] == b"caff" {
        decode_caf(bytes)
    } else {
        Err(SystemSoundError::UnsupportedFormat(
            "unrecognized container signature".into(),
        ))
    }
}

// ---------------------------------------------------------------------
// SystemSound table
// ---------------------------------------------------------------------

/// Facts about a created system sound.
#[derive(Debug, Clone, PartialEq)]
pub struct SoundInfo {
    pub id: u32,
    pub frames: usize,
    pub sample_rate: u32,
    pub channels: u16,
    pub duration: f64,
    pub peak: i16,
}

/// What one `play` call scheduled.
#[derive(Debug, Clone, PartialEq)]
pub struct PlayReceipt {
    pub id: u32,
    pub frames: usize,
    pub duration: f64,
    /// Table-clock time at which this play ends.
    pub ends_at: f64,
}

/// A completion that fired during `advance`.
#[derive(Debug, Clone, PartialEq)]
pub struct CompletionEvent {
    pub id: u32,
    /// Table-clock time the sound ended.
    pub fired_at: f64,
}

struct Sound {
    audio: DecodedAudio,
    completion: Option<Box<dyn FnMut(u32)>>,
}

struct ActivePlay {
    id: u32,
    ends_at: f64,
}

/// The SystemSoundID table behind AudioServicesCreateSystemSoundID,
/// PlaySystemSound, Add/RemoveSystemSoundCompletion, and
/// DisposeSystemSoundID.
#[derive(Default)]
pub struct SystemSoundTable {
    played: AudioPlayedLog,
    sounds: HashMap<u32, Sound>,
    disposed: HashSet<u32>,
    active: Vec<ActivePlay>,
    next_id: u32,
    now: f64,
}

impl SystemSoundTable {
    pub fn new() -> Self {
        Self {
            played: AudioPlayedLog::new(),
            sounds: HashMap::new(),
            disposed: HashSet::new(),
            active: Vec::new(),
            // User-created sounds start at 1000 on iOS; ids below
            // are the built-in system sounds.
            next_id: 1000,
            now: 0.0,
        }
    }

    pub fn now(&self) -> f64 {
        self.now
    }

    fn lookup(&self, id: u32) -> Result<&Sound> {
        if let Some(s) = self.sounds.get(&id) {
            Ok(s)
        } else if self.disposed.contains(&id) {
            Err(SystemSoundError::DisposedSoundId(id))
        } else {
            Err(SystemSoundError::UnknownSoundId(id))
        }
    }

    fn lookup_mut(&mut self, id: u32) -> Result<&mut Sound> {
        if self.sounds.contains_key(&id) {
            Ok(self.sounds.get_mut(&id).unwrap())
        } else if self.disposed.contains(&id) {
            Err(SystemSoundError::DisposedSoundId(id))
        } else {
            Err(SystemSoundError::UnknownSoundId(id))
        }
    }

    /// AudioServicesCreateSystemSoundID over in-memory file bytes.
    pub fn create_from_bytes(&mut self, bytes: &[u8]) -> Result<u32> {
        let audio = decode_sound_bytes(bytes)?;
        Ok(self.insert(audio))
    }

    /// AudioServicesCreateSystemSoundID over a file path.
    pub fn create_from_path(&mut self, path: &Path) -> Result<u32> {
        let bytes = std::fs::read(path).map_err(|e| SystemSoundError::Io(e.to_string()))?;
        self.create_from_bytes(&bytes)
    }

    /// Create from already-decoded PCM (host-side creation).
    pub fn create_from_pcm(&mut self, audio: DecodedAudio) -> Result<u32> {
        let audio = audio.validate()?;
        Ok(self.insert(audio))
    }

    fn insert(&mut self, audio: DecodedAudio) -> u32 {
        let id = self.next_id;
        self.next_id += 1;
        self.sounds.insert(
            id,
            Sound {
                audio,
                completion: None,
            },
        );
        id
    }

    pub fn info(&self, id: u32) -> Result<SoundInfo> {
        let sound = self.lookup(id)?;
        Ok(SoundInfo {
            id,
            frames: sound.audio.frames(),
            sample_rate: sound.audio.sample_rate,
            channels: sound.audio.channels,
            duration: sound.audio.duration(),
            peak: sound.audio.peak(),
        })
    }

    pub fn contains(&self, id: u32) -> bool {
        self.sounds.contains_key(&id)
    }

    pub fn len(&self) -> usize {
        self.sounds.len()
    }

    pub fn is_empty(&self) -> bool {
        self.sounds.is_empty()
    }

    /// AudioServicesPlaySystemSound: write the decoded PCM to the
    /// sink and schedule the end (and its completion) at
    /// now + duration.
    pub fn play(&mut self, id: u32, sink: &mut dyn AudioSink) -> Result<PlayReceipt> {
        let (frames, duration, samples) = {
            let sound = self.lookup(id)?;
            (
                sound.audio.frames(),
                sound.audio.duration(),
                sound.audio.samples.clone(),
            )
        };
        sink.write(&samples)?;
        self.played.record(AudioPath::SystemSounds, &samples);
        let ends_at = self.now + duration;
        self.active.push(ActivePlay { id, ends_at });
        Ok(PlayReceipt {
            id,
            frames,
            duration,
            ends_at,
        })
    }

    /// AudioServicesAddSystemSoundCompletion: keep the callback;
    /// it fires once at the end of each play until removed or the
    /// sound is disposed.
    pub fn add_completion(&mut self, id: u32, completion: Box<dyn FnMut(u32)>) -> Result<()> {
        self.lookup_mut(id)?.completion = Some(completion);
        Ok(())
    }

    /// AudioServicesRemoveSystemSoundCompletion.
    pub fn remove_completion(&mut self, id: u32) -> Result<()> {
        self.lookup_mut(id)?.completion = None;
        Ok(())
    }

    pub fn has_completion(&self, id: u32) -> Result<bool> {
        Ok(self.lookup(id)?.completion.is_some())
    }

    /// AudioServicesDisposeSystemSoundID: forget the sound and its
    /// completion. A play already in flight is cancelled without
    /// firing. Later use of the id is a typed DisposedSoundId.
    pub fn dispose(&mut self, id: u32) -> Result<()> {
        self.lookup(id)?;
        self.sounds.remove(&id);
        self.disposed.insert(id);
        self.active.retain(|p| p.id != id);
        Ok(())
    }

    /// Audio-played summary for this table's plays. The first
    /// call starts recording; later calls drain new plays into
    /// running totals.
    pub fn played_summary(&mut self, route: &str, volume: f32) -> AudioPlayedSummary {
        self.played.summary(route, volume)
    }

    pub fn active_plays(&self) -> usize {
        self.active.len()
    }

    pub fn is_playing(&self, id: u32) -> bool {
        self.active.iter().any(|p| p.id == id)
    }

    /// Move the table clock forward. Every play whose end has been
    /// reached fires its completion exactly once (when one is
    /// registered at that moment) and is reported.
    pub fn advance(&mut self, seconds: f64) -> Vec<CompletionEvent> {
        if seconds > 0.0 {
            self.now += seconds;
        }
        let mut fired = Vec::new();
        let mut still_active = Vec::new();
        let active = std::mem::take(&mut self.active);
        for play in active {
            if play.ends_at <= self.now {
                if let Some(sound) = self.sounds.get_mut(&play.id) {
                    if let Some(cb) = sound.completion.as_mut() {
                        cb(play.id);
                    }
                }
                fired.push(CompletionEvent {
                    id: play.id,
                    fired_at: play.ends_at,
                });
            } else {
                still_active.push(play);
            }
        }
        self.active = still_active;
        fired.sort_by(|a, b| a.fired_at.partial_cmp(&b.fired_at).unwrap());
        fired
    }
}

// ---------------------------------------------------------------------
// AudioSession route properties
// ---------------------------------------------------------------------

/// One input or output port in a route description.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutePort {
    /// kAudioSessionPort_* value, e.g. "Speaker", "MicrophoneBuiltIn".
    pub port_type: String,
    pub port_name: String,
}

/// AudioRouteDescription: the ports making up the current route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteDescription {
    pub inputs: Vec<RoutePort>,
    pub outputs: Vec<RoutePort>,
}

/// A value AudioSessionGetProperty can return on this surface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudioSessionProperty {
    /// 'rout': the route name string.
    Route(String),
    /// 'crar': the current hardware route description.
    CurrentRoute(RouteDescription),
}

/// AudioSessionGetProperty for the route properties: a phone with
/// nothing plugged in — built-in microphone in, speaker out.
pub fn audio_session_property(property: u32) -> Result<AudioSessionProperty> {
    match property {
        PROPERTY_AUDIO_ROUTE => Ok(AudioSessionProperty::Route("Speaker".to_string())),
        PROPERTY_CURRENT_HARDWARE_ROUTE => {
            Ok(AudioSessionProperty::CurrentRoute(RouteDescription {
                inputs: vec![RoutePort {
                    port_type: "MicrophoneBuiltIn".to_string(),
                    port_name: "Built-in Microphone".to_string(),
                }],
                outputs: vec![RoutePort {
                    port_type: "Speaker".to_string(),
                    port_name: "Speaker".to_string(),
                }],
            }))
        }
        other => Err(SystemSoundError::UnsupportedProperty(other)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio_output::WavFileSink;
    use std::cell::RefCell;
    use std::rc::Rc;

    // ---- fixture builders (generated in-test, nothing committed) ----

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

    fn f64_to_extended80(v: f64) -> [u8; 10] {
        // Only exact powers-of-two-scaled rates are used in tests;
        // build via exponent/mantissa split of the f64.
        let bits = v.to_bits();
        let sign = ((bits >> 63) & 1) as u16;
        let exp = ((bits >> 52) & 0x7FF) as i32;
        let frac = bits & ((1u64 << 52) - 1);
        let ext_exp = (exp - 1023 + 16383) as u16;
        let mantissa = (1u64 << 63) | (frac << 11);
        let mut out = [0u8; 10];
        out[0] = ((sign << 7) | (ext_exp >> 8)) as u8;
        out[1] = (ext_exp & 0xFF) as u8;
        out[2..10].copy_from_slice(&mantissa.to_be_bytes());
        out
    }

    fn aiff_bytes(samples: &[i16], rate: u32, channels: u16, aifc: bool) -> Vec<u8> {
        let frames = (samples.len() / channels as usize) as u32;
        let mut comm = Vec::new();
        comm.extend_from_slice(&(channels as i16).to_be_bytes());
        comm.extend_from_slice(&frames.to_be_bytes());
        comm.extend_from_slice(&16i16.to_be_bytes());
        comm.extend_from_slice(&f64_to_extended80(rate as f64));
        if aifc {
            comm.extend_from_slice(b"NONE");
            comm.extend_from_slice(&0u32.to_be_bytes()); // empty name
        }
        let mut ssnd = Vec::new();
        ssnd.extend_from_slice(&0u32.to_be_bytes());
        ssnd.extend_from_slice(&0u32.to_be_bytes());
        for s in samples {
            ssnd.extend_from_slice(&s.to_be_bytes());
        }
        let mut body = Vec::new();
        body.extend_from_slice(if aifc { b"AIFC" } else { b"AIFF" });
        body.extend_from_slice(b"COMM");
        body.extend_from_slice(&(comm.len() as u32).to_be_bytes());
        body.extend_from_slice(&comm);
        if comm.len() % 2 == 1 {
            body.push(0);
        }
        body.extend_from_slice(b"SSND");
        body.extend_from_slice(&(ssnd.len() as u32).to_be_bytes());
        body.extend_from_slice(&ssnd);
        let mut b = Vec::new();
        b.extend_from_slice(b"FORM");
        b.extend_from_slice(&(body.len() as u32).to_be_bytes());
        b.extend_from_slice(&body);
        b
    }

    fn caf_bytes(samples: &[i16], rate: u32, channels: u32, format: &[u8; 4]) -> Vec<u8> {
        let mut desc = Vec::new();
        desc.extend_from_slice(&(rate as f64).to_be_bytes());
        desc.extend_from_slice(format);
        // flags: signed integer | packed | big-endian
        desc.extend_from_slice(&(4u32 | 8 | 2).to_be_bytes());
        desc.extend_from_slice(&(channels * 2).to_be_bytes()); // bytes per packet
        desc.extend_from_slice(&1u32.to_be_bytes()); // frames per packet
        desc.extend_from_slice(&channels.to_be_bytes());
        desc.extend_from_slice(&16u32.to_be_bytes());
        let mut data = Vec::new();
        data.extend_from_slice(&0u32.to_be_bytes()); // edit count
        for s in samples {
            data.extend_from_slice(&s.to_be_bytes());
        }
        let mut b = Vec::new();
        b.extend_from_slice(b"caff");
        b.extend_from_slice(&1u16.to_be_bytes());
        b.extend_from_slice(&0u16.to_be_bytes());
        b.extend_from_slice(b"desc");
        b.extend_from_slice(&(desc.len() as i64).to_be_bytes());
        b.extend_from_slice(&desc);
        b.extend_from_slice(b"data");
        b.extend_from_slice(&(data.len() as i64).to_be_bytes());
        b.extend_from_slice(&data);
        b
    }

    fn probe_samples() -> Vec<i16> {
        // 0.25 s of stereo at 22050 Hz with a known peak.
        let mut s = Vec::new();
        for n in 0..5512 {
            let v = ((n % 64) as i16 - 32) * 500;
            s.push(v);
            s.push(-v);
        }
        s[100] = 30_000;
        s
    }

    // ---- decoder probe: count / rate / channels / peak per container ----

    #[test]
    fn wav_fixture_decodes_with_measured_facts() {
        let samples = probe_samples();
        let decoded = decode_sound_bytes(&wav_bytes(&samples, 22050, 2)).unwrap();
        assert_eq!(decoded.sample_rate, 22050);
        assert_eq!(decoded.channels, 2);
        assert_eq!(decoded.frames(), 5512);
        assert_eq!(decoded.samples.len(), samples.len());
        assert_eq!(decoded.samples, samples);
        assert_eq!(decoded.peak(), 30_000);
        assert!((decoded.duration() - 5512.0 / 22050.0).abs() < 1e-12);
    }

    #[test]
    fn aiff_fixture_decodes_with_measured_facts() {
        let samples = probe_samples();
        for aifc in [false, true] {
            let decoded = decode_sound_bytes(&aiff_bytes(&samples, 22050, 2, aifc)).unwrap();
            assert_eq!(decoded.sample_rate, 22050, "aifc={aifc}");
            assert_eq!(decoded.channels, 2);
            assert_eq!(decoded.frames(), 5512);
            assert_eq!(decoded.samples, samples);
            assert_eq!(decoded.peak(), 30_000);
        }
    }

    #[test]
    fn caf_fixture_decodes_with_measured_facts() {
        let samples = probe_samples();
        let decoded = decode_sound_bytes(&caf_bytes(&samples, 22050, 2, b"lpcm")).unwrap();
        assert_eq!(decoded.sample_rate, 22050);
        assert_eq!(decoded.channels, 2);
        assert_eq!(decoded.frames(), 5512);
        assert_eq!(decoded.samples, samples);
        assert_eq!(decoded.peak(), 30_000);
    }

    #[test]
    fn wav_8bit_and_float32_decode() {
        // 8-bit unsigned PCM WAV.
        let mut b = Vec::new();
        let data: [u8; 4] = [128, 255, 0, 192];
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
        b.extend_from_slice(b"WAVEfmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&8000u32.to_le_bytes());
        b.extend_from_slice(&8000u32.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&8u16.to_le_bytes());
        b.extend_from_slice(b"data");
        b.extend_from_slice(&(data.len() as u32).to_le_bytes());
        b.extend_from_slice(&data);
        let decoded = decode_sound_bytes(&b).unwrap();
        assert_eq!(decoded.samples, vec![0, 127 * 256, -128 * 256, 64 * 256]);
        assert_eq!(decoded.frames(), 4);
    }

    // ---- typed refusals ----

    #[test]
    fn unsupported_and_broken_files_are_typed_refusals() {
        assert!(matches!(
            decode_sound_bytes(b"ID3\x03\x00not a sound"),
            Err(SystemSoundError::UnsupportedFormat(_))
        ));
        assert!(matches!(
            decode_sound_bytes(&caf_bytes(&probe_samples(), 22050, 2, b"aac ")),
            Err(SystemSoundError::UnsupportedCodec(_))
        ));
        // WAV with a compressed format tag (6 = A-law).
        let mut wav = wav_bytes(&probe_samples(), 22050, 2);
        wav[20] = 6;
        wav[21] = 0;
        assert!(matches!(
            decode_sound_bytes(&wav),
            Err(SystemSoundError::UnsupportedCodec(_))
        ));
        // Truncated WAV data chunk.
        let wav = wav_bytes(&probe_samples(), 22050, 2);
        assert!(matches!(
            decode_sound_bytes(&wav[..wav.len() - 10]),
            Err(SystemSoundError::Truncated(_))
        ));
        // AIFC with a compressed codec.
        let mut aifc = aiff_bytes(&probe_samples(), 22050, 2, true);
        let pos = aifc.windows(4).position(|w| w == b"NONE").unwrap();
        aifc[pos..pos + 4].copy_from_slice(b"ima4");
        assert!(matches!(
            decode_sound_bytes(&aifc),
            Err(SystemSoundError::UnsupportedCodec(_))
        ));
        // Zero-frame sound.
        assert!(matches!(
            decode_sound_bytes(&wav_bytes(&[], 22050, 2)),
            Err(SystemSoundError::EmptyAudio)
        ));
    }

    // ---- table behavior ----

    #[test]
    fn play_writes_pcm_to_sink_and_completion_fires_once_at_end() {
        let samples = probe_samples();
        let mut table = SystemSoundTable::new();
        let id = table
            .create_from_bytes(&wav_bytes(&samples, 22050, 2))
            .unwrap();
        let info = table.info(id).unwrap();
        assert_eq!(info.frames, 5512);
        assert_eq!(info.sample_rate, 22050);
        assert_eq!(info.channels, 2);
        assert_eq!(info.peak, 30_000);

        let fired = Rc::new(RefCell::new(Vec::new()));
        let fired_cb = Rc::clone(&fired);
        table
            .add_completion(id, Box::new(move |sid| fired_cb.borrow_mut().push(sid)))
            .unwrap();
        assert!(table.has_completion(id).unwrap());

        let mut sink = WavFileSink::new(2);
        let receipt = table.play(id, &mut sink).unwrap();
        assert_eq!(receipt.frames, 5512);
        assert!((receipt.duration - 5512.0 / 22050.0).abs() < 1e-12);
        assert_eq!(sink.samples(), samples.as_slice());
        assert_eq!(sink.frames_written(), 5512);
        assert!(table.is_playing(id));

        // Before the end: nothing fires.
        assert!(table.advance(receipt.duration / 2.0).is_empty());
        assert!(fired.borrow().is_empty());
        assert!(table.is_playing(id));

        // Crossing the end: completion fires exactly once, at the end.
        let events = table.advance(receipt.duration);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].id, id);
        assert!((events[0].fired_at - receipt.ends_at).abs() < 1e-12);
        assert_eq!(*fired.borrow(), vec![id]);
        assert!(!table.is_playing(id));

        // Later advances do not refire.
        assert!(table.advance(10.0).is_empty());
        assert_eq!(fired.borrow().len(), 1);

        // A second play fires the kept completion once more.
        table.play(id, &mut sink).unwrap();
        assert_eq!(table.advance(1.0).len(), 1);
        assert_eq!(fired.borrow().len(), 2);
    }

    #[test]
    fn removed_completion_does_not_fire() {
        let mut table = SystemSoundTable::new();
        let id = table
            .create_from_bytes(&caf_bytes(&probe_samples(), 22050, 2, b"lpcm"))
            .unwrap();
        let fired = Rc::new(RefCell::new(0usize));
        let fired_cb = Rc::clone(&fired);
        table
            .add_completion(id, Box::new(move |_| *fired_cb.borrow_mut() += 1))
            .unwrap();
        table.remove_completion(id).unwrap();
        assert!(!table.has_completion(id).unwrap());
        let mut sink = WavFileSink::new(2);
        table.play(id, &mut sink).unwrap();
        let events = table.advance(1.0);
        assert_eq!(events.len(), 1); // the play still ends
        assert_eq!(*fired.borrow(), 0); // but no callback ran
    }

    #[test]
    fn dispose_then_play_and_unknown_id_are_typed_refusals() {
        let mut table = SystemSoundTable::new();
        let id = table
            .create_from_bytes(&aiff_bytes(&probe_samples(), 22050, 2, false))
            .unwrap();
        let mut sink = WavFileSink::new(2);
        table.play(id, &mut sink).unwrap();
        table.dispose(id).unwrap();
        assert!(!table.contains(id));
        assert!(!table.is_playing(id)); // in-flight play cancelled
        assert!(matches!(
            table.play(id, &mut sink),
            Err(SystemSoundError::DisposedSoundId(x)) if x == id
        ));
        assert!(matches!(
            table.info(id),
            Err(SystemSoundError::DisposedSoundId(_))
        ));
        assert!(matches!(
            table.dispose(id),
            Err(SystemSoundError::DisposedSoundId(_))
        ));
        assert!(matches!(
            table.play(4242, &mut sink),
            Err(SystemSoundError::UnknownSoundId(4242))
        ));
        assert!(matches!(
            table.add_completion(4242, Box::new(|_| {})),
            Err(SystemSoundError::UnknownSoundId(4242))
        ));
        assert!(matches!(
            table.remove_completion(4242),
            Err(SystemSoundError::UnknownSoundId(4242))
        ));
        // The cancelled play never fires a completion.
        assert!(table.advance(10.0).is_empty());
    }

    #[test]
    fn create_from_path_round_trips_and_missing_file_is_io_error() {
        let path = std::env::temp_dir().join("ios-runtime-system-sound-test.caf");
        std::fs::write(&path, caf_bytes(&probe_samples(), 22050, 2, b"lpcm")).unwrap();
        let mut table = SystemSoundTable::new();
        let id = table.create_from_path(&path).unwrap();
        assert_eq!(table.info(id).unwrap().frames, 5512);
        let missing = std::env::temp_dir().join("ios-runtime-no-such-sound.wav");
        assert!(matches!(
            table.create_from_path(&missing),
            Err(SystemSoundError::Io(_))
        ));
        assert_eq!(table.len(), 1);
    }

    #[test]
    fn overlapping_plays_fire_in_end_order() {
        let mut table = SystemSoundTable::new();
        let short = table
            .create_from_pcm(DecodedAudio {
                samples: vec![7i16; 2205],
                sample_rate: 22050,
                channels: 1,
            })
            .unwrap();
        let long = table
            .create_from_pcm(DecodedAudio {
                samples: vec![9i16; 44100],
                sample_rate: 22050,
                channels: 1,
            })
            .unwrap();
        let mut sink = WavFileSink::new(1);
        table.play(long, &mut sink).unwrap();
        table.play(short, &mut sink).unwrap();
        assert_eq!(table.active_plays(), 2);
        let events = table.advance(3.0);
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].id, short);
        assert!((events[0].fired_at - 0.1).abs() < 1e-9);
        assert_eq!(events[1].id, long);
        assert!((events[1].fired_at - 2.0).abs() < 1e-9);
    }

    // ---- route properties ----

    #[test]
    fn route_properties_answer_speaker_and_built_in_mic() {
        assert_eq!(PROPERTY_AUDIO_ROUTE, fourcc(b"rout"));
        assert_eq!(PROPERTY_CURRENT_HARDWARE_ROUTE, fourcc(b"crar"));
        assert_eq!(
            audio_session_property(PROPERTY_AUDIO_ROUTE).unwrap(),
            AudioSessionProperty::Route("Speaker".to_string())
        );
        let AudioSessionProperty::CurrentRoute(route) =
            audio_session_property(PROPERTY_CURRENT_HARDWARE_ROUTE).unwrap()
        else {
            panic!("crar must answer a route description");
        };
        assert_eq!(route.inputs.len(), 1);
        assert_eq!(route.inputs[0].port_type, "MicrophoneBuiltIn");
        assert_eq!(route.outputs.len(), 1);
        assert_eq!(route.outputs[0].port_type, "Speaker");
        assert!(matches!(
            audio_session_property(fourcc(b"zzzz")),
            Err(SystemSoundError::UnsupportedProperty(_))
        ));
    }
}
