//! AVFoundation-compatible audio session, players, assets, and capture.
//!
//! Milestone 7. All state is real Rust state: sample counts give
//! durations, play/pause/stop move a position clock, loops wrap.
//! No audio is produced on this VM: there is no audio device here,
//! so playback time advances only through `advance()`, which tests
//! and the host drive. Nothing here claims to make sound.
//!
//! The `audio_output` module adds the output path: a bridge with
//! the AAudio create/start/stop state machine, a sine generator,
//! and a WAV file sink for verification.

pub mod audio_output;
pub mod audio_played;
pub mod audio_queue;
pub mod decode;
pub mod mp4;
pub mod engine;
pub mod export;
pub mod queue;
pub mod recorder;
pub mod round2;
pub mod round3;
pub mod round4;
pub mod round5;
pub mod round6;
pub mod round7;
pub mod round8;
pub mod round9;
pub mod round10;
pub mod round11;
pub mod round12;
pub mod round13;
pub mod round14;
pub mod round15;
pub mod round16;
pub mod route_picker;
pub mod speech;
pub mod system_sounds;
pub mod video;

pub use audio_output::{
    AudioTimeStamp, DeviceClock, FnHostClock, HostClock, MonotonicHostClock,
    DEFAULT_PERIOD_FRAMES,
};
pub use audio_played::{
    buffer_audible, combined_summary, AudioPath, AudioPlayedLog, AudioPlayedSummary, PathCounts,
};
pub use audio_queue::{
    AudioQueueError, AudioQueueTable, AudioStreamFormat, DecodedPcmSource, FrameSource,
    OfflineRenderOutcome,
};
pub use engine::{AVAudioEngine, AVAudioMixerNode, AVAudioPlayerNode, AVAudioUnit};
pub use export::{
    AVAssetExportSession, AVAssetExportSessionStatus, AVAssetReader, AVAssetReaderStatus,
    AVAssetWriter, AVAssetWriterStatus,
};
pub use queue::{AVPlayerLayer, AVQueuePlayer, VideoGravity};
pub use recorder::{AVAudioRecorder, RecorderSettings};
pub use round2::{
    AudioSessionManager, CaptureController, CompositionExporter, EngineGraph, QueueController,
    RecorderSession, RoutePickerController, SpeechQueue, VideoTrackReader,
};
pub use route_picker::AVRoutePickerView;
pub use speech::{AVSpeechSynthesizer, AVSpeechUtterance, SpeechEvent};
pub use system_sounds::{
    audio_session_property, decode_sound_bytes, fourcc, AudioSessionProperty,
    CompletionEvent, DecodedAudio, PlayReceipt, RouteDescription, RoutePort, SoundInfo,
    SystemSoundError, SystemSoundTable, PROPERTY_AUDIO_ROUTE,
    PROPERTY_CURRENT_HARDWARE_ROUTE,
};
pub use video::{
    AVMediaComposition, AVVideoTrack, CapturedPhoto, ExportedComposition, TimeObserver,
    VideoFrame,
};

use std::collections::HashMap;
use std::fmt;

#[derive(Debug, PartialEq)]
pub enum AVError {
    InvalidSampleRate(u32),
    InvalidChannels(u16),
    EmptyBuffer,
    UnknownTrack(u32),
    DuplicateInput(String),
    DuplicateOutput(String),
    EmptyName,
    NotReady,
    UnknownFrame(u32),
    UnknownObserver(u32),
    InvalidInterval(f64),
    UnknownRoute(String),
    NotRunning,
    MissingOutput(String),
    UnknownNode(u32),
    NotStarted,
    ExportFailed(String),
}

impl fmt::Display for AVError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSampleRate(r) => write!(f, "invalid sample rate {r}"),
            Self::InvalidChannels(c) => write!(f, "invalid channel count {c}"),
            Self::EmptyBuffer => write!(f, "audio buffer is empty"),
            Self::UnknownTrack(id) => write!(f, "unknown track {id}"),
            Self::DuplicateInput(n) => write!(f, "input {n} is already added"),
            Self::DuplicateOutput(n) => write!(f, "output {n} is already added"),
            Self::EmptyName => write!(f, "input or output name is empty"),
            Self::NotReady => write!(f, "player item is not ready to play"),
            Self::UnknownFrame(i) => write!(f, "unknown video frame {i}"),
            Self::UnknownObserver(id) => write!(f, "unknown time observer {id}"),
            Self::InvalidInterval(i) => write!(f, "invalid observer interval {i}"),
            Self::UnknownRoute(r) => write!(f, "unknown audio route {r}"),
            Self::NotRunning => write!(f, "capture session is not running"),
            Self::MissingOutput(o) => write!(f, "capture session has no {o} output"),
            Self::UnknownNode(id) => write!(f, "unknown audio node {id}"),
            Self::NotStarted => write!(f, "operation requires a started session"),
            Self::ExportFailed(m) => write!(f, "export failed: {m}"),
        }
    }
}

impl std::error::Error for AVError {}

/// AVAudioSession categories. Default is SoloAmbient, as on iOS.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioSessionCategory {
    Ambient,
    SoloAmbient,
    Playback,
    Record,
    PlayAndRecord,
    MultiRoute,
}

/// An audio output route. AirPlay is a mock route: the session
/// records the selection, but no device is reached from this VM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudioSessionRoute {
    BuiltInSpeaker,
    AirPlay(String),
    Bluetooth(String),
}

impl AudioSessionRoute {
    pub fn name(&self) -> String {
        match self {
            Self::BuiltInSpeaker => "Built-in Speaker".to_string(),
            Self::AirPlay(name) => format!("AirPlay: {name}"),
            Self::Bluetooth(name) => format!("Bluetooth: {name}"),
        }
    }
}

/// AVAudioSession: category, mode, activation. No audio routing
/// happens here; this is the session state guest code reads and sets.
#[derive(Debug, Clone)]
pub struct AVAudioSession {
    pub category: AudioSessionCategory,
    pub mode: String,
    pub active: bool,
    pub other_audio_playing: bool,
    pub route: AudioSessionRoute,
}

impl AVAudioSession {
    pub fn new() -> Self {
        Self {
            category: AudioSessionCategory::SoloAmbient,
            mode: "default".to_string(),
            active: false,
            other_audio_playing: false,
            route: AudioSessionRoute::BuiltInSpeaker,
        }
    }

    pub fn set_category(&mut self, category: AudioSessionCategory) {
        self.category = category;
    }

    pub fn set_mode(&mut self, mode: &str) {
        self.mode = mode.to_string();
    }

    pub fn set_active(&mut self, active: bool) {
        self.active = active;
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    /// The routes a guest can select. AirPlay and Bluetooth
    /// entries are fixed mock devices; selecting one records
    /// the route, it does not open a connection.
    pub fn available_routes() -> Vec<AudioSessionRoute> {
        vec![
            AudioSessionRoute::BuiltInSpeaker,
            AudioSessionRoute::AirPlay("Living Room TV".to_string()),
            AudioSessionRoute::Bluetooth("Headphones".to_string()),
        ]
    }

    pub fn current_route(&self) -> &AudioSessionRoute {
        &self.route
    }

    pub fn set_route(&mut self, route: AudioSessionRoute) -> Result<(), AVError> {
        if !Self::available_routes().contains(&route) {
            return Err(AVError::UnknownRoute(route.name()));
        }
        self.route = route;
        Ok(())
    }
}

impl Default for AVAudioSession {
    fn default() -> Self {
        Self::new()
    }
}

/// AVAudioPlayer over an in-memory PCM buffer. Duration comes from
/// the sample count, sample rate, and channel count. `advance`
/// moves the position clock while playing; a real audio clock does
/// not exist on this VM.
#[derive(Debug, Clone)]
pub struct AVAudioPlayer {
    samples: Vec<i16>,
    sample_rate: u32,
    channels: u16,
    playing: bool,
    current_time: f64,
    volume: f32,
    pan: f32,
    number_of_loops: i32,
    loops_played: u32,
}

impl AVAudioPlayer {
    pub fn new_pcm(
        samples: Vec<i16>,
        sample_rate: u32,
        channels: u16,
    ) -> Result<Self, AVError> {
        if sample_rate == 0 {
            return Err(AVError::InvalidSampleRate(sample_rate));
        }
        if channels == 0 {
            return Err(AVError::InvalidChannels(channels));
        }
        if samples.is_empty() {
            return Err(AVError::EmptyBuffer);
        }
        Ok(Self {
            samples,
            sample_rate,
            channels,
            playing: false,
            current_time: 0.0,
            volume: 1.0,
            pan: 0.0,
            number_of_loops: 0,
            loops_played: 0,
        })
    }

    fn frame_count(&self) -> usize {
        self.samples.len() / self.channels as usize
    }

    pub fn duration(&self) -> f64 {
        self.frame_count() as f64 / self.sample_rate as f64
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn channels(&self) -> u16 {
        self.channels
    }

    pub fn is_playing(&self) -> bool {
        self.playing
    }

    pub fn current_time(&self) -> f64 {
        self.current_time
    }

    pub fn volume(&self) -> f32 {
        self.volume
    }

    pub fn set_volume(&mut self, volume: f32) {
        self.volume = volume.clamp(0.0, 1.0);
    }

    pub fn pan(&self) -> f32 {
        self.pan
    }

    pub fn set_pan(&mut self, pan: f32) {
        self.pan = pan.clamp(-1.0, 1.0);
    }

    pub fn number_of_loops(&self) -> i32 {
        self.number_of_loops
    }

    pub fn set_number_of_loops(&mut self, loops: i32) {
        self.number_of_loops = loops;
    }

    pub fn loops_played(&self) -> u32 {
        self.loops_played
    }

    pub fn prepare_to_play(&self) -> bool {
        self.duration() > 0.0
    }

    /// Starts playback. Returns false when there is nothing to play.
    pub fn play(&mut self) -> bool {
        if self.duration() <= 0.0 {
            return false;
        }
        if self.current_time >= self.duration() {
            self.current_time = 0.0;
            self.loops_played = 0;
        }
        self.playing = true;
        true
    }

    pub fn pause(&mut self) {
        self.playing = false;
    }

    pub fn stop(&mut self) {
        self.playing = false;
        self.current_time = 0.0;
        self.loops_played = 0;
    }

    pub fn set_current_time(&mut self, time: f64) {
        self.current_time = time.clamp(0.0, self.duration());
    }

    /// Moves the position clock by `seconds` while playing. At the
    /// end of the buffer it loops while loops remain (or forever
    /// when number_of_loops is -1), otherwise it stops at the end.
    pub fn advance(&mut self, seconds: f64) {
        if !self.playing || seconds <= 0.0 {
            return;
        }
        let duration = self.duration();
        if duration <= 0.0 {
            self.playing = false;
            return;
        }
        let mut t = self.current_time + seconds;
        while t >= duration {
            if self.number_of_loops == -1
                || self.loops_played < self.number_of_loops as u32
            {
                t -= duration;
                self.loops_played += 1;
            } else {
                t = duration;
                self.playing = false;
                break;
            }
        }
        self.current_time = t;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackKind {
    Audio,
    Video,
    Text,
}

#[derive(Debug, Clone)]
pub struct AVAssetTrack {
    pub id: u32,
    pub kind: TrackKind,
    pub duration: f64,
}

/// AVAsset: duration and tracks. No media is decoded here.
/// `load` marks the asset loaded; a fresh asset is not loaded
/// until the caller loads it.
#[derive(Debug, Clone)]
pub struct AVAsset {
    pub duration: f64,
    pub tracks: Vec<AVAssetTrack>,
    pub loaded: bool,
}

impl AVAsset {
    pub fn new(duration: f64, tracks: Vec<AVAssetTrack>) -> Self {
        Self {
            duration,
            tracks,
            loaded: false,
        }
    }

    /// Mark the asset loaded. Loading here is a state change,
    /// not a decode: the tracks are already in memory.
    pub fn load(&mut self) {
        self.loaded = true;
    }

    pub fn is_loaded(&self) -> bool {
        self.loaded
    }

    pub fn track_with_id(&self, id: u32) -> Result<&AVAssetTrack, AVError> {
        self.tracks
            .iter()
            .find(|t| t.id == id)
            .ok_or(AVError::UnknownTrack(id))
    }

    pub fn tracks_of_kind(&self, kind: TrackKind) -> Vec<&AVAssetTrack> {
        self.tracks.iter().filter(|t| t.kind == kind).collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayerStatus {
    Unknown,
    ReadyToPlay,
    Failed,
}

/// AVPlayerItem: an asset plus playback position and status.
#[derive(Debug, Clone)]
pub struct AVPlayerItem {
    pub asset: AVAsset,
    pub status: PlayerStatus,
    pub current_time: f64,
}

impl AVPlayerItem {
    pub fn new(asset: AVAsset) -> Self {
        let status = if asset.duration > 0.0 {
            PlayerStatus::ReadyToPlay
        } else {
            PlayerStatus::Failed
        };
        Self {
            asset,
            status,
            current_time: 0.0,
        }
    }

    pub fn duration(&self) -> f64 {
        self.asset.duration
    }
}

/// AVPlayer: play/pause/seek over an AVPlayerItem. Position moves
/// through `advance()`, at `rate` times real time. Periodic time
/// observers fire when the position crosses their interval
/// boundaries during `advance()`; their fired times are recorded
/// on the observer for the host to read.
#[derive(Debug, Clone)]
pub struct AVPlayer {
    pub item: AVPlayerItem,
    rate: f32,
    observers: HashMap<u32, TimeObserver>,
    next_observer: u32,
    video_track: Option<AVVideoTrack>,
}

impl AVPlayer {
    pub fn new(item: AVPlayerItem) -> Self {
        Self {
            item,
            rate: 0.0,
            observers: HashMap::new(),
            next_observer: 1,
            video_track: None,
        }
    }

    pub fn rate(&self) -> f32 {
        self.rate
    }

    pub fn is_playing(&self) -> bool {
        self.rate > 0.0
    }

    pub fn current_time(&self) -> f64 {
        self.item.current_time
    }

    pub fn play(&mut self) -> Result<(), AVError> {
        if self.item.status != PlayerStatus::ReadyToPlay {
            return Err(AVError::NotReady);
        }
        if self.item.current_time >= self.item.duration() {
            self.item.current_time = 0.0;
        }
        self.rate = 1.0;
        Ok(())
    }

    pub fn pause(&mut self) {
        self.rate = 0.0;
    }

    pub fn set_rate(&mut self, rate: f32) -> Result<(), AVError> {
        if rate > 0.0 && self.item.status != PlayerStatus::ReadyToPlay {
            return Err(AVError::NotReady);
        }
        self.rate = rate.max(0.0);
        Ok(())
    }

    pub fn seek(&mut self, time: f64) {
        self.item.current_time = time.clamp(0.0, self.item.duration());
    }

    pub fn advance(&mut self, seconds: f64) {
        if self.rate <= 0.0 || seconds <= 0.0 {
            return;
        }
        let from = self.item.current_time;
        let t = from + seconds * self.rate as f64;
        let to = if t >= self.item.duration() {
            self.item.current_time = self.item.duration();
            self.rate = 0.0;
            self.item.duration()
        } else {
            self.item.current_time = t;
            t
        };
        for observer in self.observers.values_mut() {
            observer.tick(from, to);
        }
    }

    /// Add a periodic time observer. Returns its id. Fires are
    /// recorded on the observer and read with `observer_events`.
    pub fn add_periodic_time_observer(&mut self, interval: f64) -> Result<u32, AVError> {
        if !(interval > 0.0) {
            return Err(AVError::InvalidInterval(interval));
        }
        let id = self.next_observer;
        self.next_observer += 1;
        self.observers
            .insert(id, TimeObserver::new(id, interval));
        Ok(id)
    }

    pub fn observer_events(&self, id: u32) -> Result<&[f64], AVError> {
        self.observers
            .get(&id)
            .map(|o| o.fired.as_slice())
            .ok_or(AVError::UnknownObserver(id))
    }

    pub fn remove_time_observer(&mut self, id: u32) -> bool {
        self.observers.remove(&id).is_some()
    }

    /// Attach a video track; `current_video_frame` then returns
    /// the synthetic frame covering the playback position.
    pub fn set_video_track(&mut self, track: AVVideoTrack) {
        self.video_track = Some(track);
    }

    pub fn current_video_frame(&self) -> Option<VideoFrame> {
        let track = self.video_track.as_ref()?;
        track.frame_at_time(self.item.current_time).ok()
    }
}

/// AVCaptureSession presets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapturePreset {
    Photo,
    High,
    Medium,
    Low,
    InputPriority,
    Hd1280x720,
    Hd1920x1080,
    Hd4k3840x2160,
    Cif352x288,
    Vga640x480,
}

/// AVCaptureSession: inputs, outputs, running state. No frames are
/// captured on this VM; there is no camera here.
#[derive(Debug, Clone)]
pub struct AVCaptureSession {
    pub preset: CapturePreset,
    pub inputs: Vec<String>,
    pub outputs: Vec<String>,
    pub running: bool,
    frame_index: u32,
}

impl AVCaptureSession {
    pub fn new() -> Self {
        Self {
            preset: CapturePreset::High,
            inputs: Vec::new(),
            outputs: Vec::new(),
            running: false,
            frame_index: 0,
        }
    }

    pub fn set_preset(&mut self, preset: CapturePreset) {
        self.preset = preset;
    }

    pub fn can_add_input(&self, name: &str) -> bool {
        !name.is_empty() && !self.inputs.iter().any(|i| i == name)
    }

    pub fn add_input(&mut self, name: &str) -> Result<(), AVError> {
        if name.is_empty() {
            return Err(AVError::EmptyName);
        }
        if self.inputs.iter().any(|i| i == name) {
            return Err(AVError::DuplicateInput(name.to_string()));
        }
        self.inputs.push(name.to_string());
        Ok(())
    }

    pub fn remove_input(&mut self, name: &str) -> bool {
        let before = self.inputs.len();
        self.inputs.retain(|i| i != name);
        self.inputs.len() != before
    }

    pub fn add_output(&mut self, name: &str) -> Result<(), AVError> {
        if name.is_empty() {
            return Err(AVError::EmptyName);
        }
        if self.outputs.iter().any(|o| o == name) {
            return Err(AVError::DuplicateOutput(name.to_string()));
        }
        self.outputs.push(name.to_string());
        Ok(())
    }

    pub fn start_running(&mut self) {
        self.running = true;
    }

    pub fn stop_running(&mut self) {
        self.running = false;
    }

    pub fn is_running(&self) -> bool {
        self.running
    }

    /// The still-image size for the current preset.
    pub fn photo_dimensions(&self) -> (u32, u32) {
        match self.preset {
            CapturePreset::Photo => (4032, 3024),
            CapturePreset::Hd4k3840x2160 => (3840, 2160),
            CapturePreset::Hd1920x1080 => (1920, 1080),
            CapturePreset::Hd1280x720 => (1280, 720),
            CapturePreset::Vga640x480 => (640, 480),
            CapturePreset::Cif352x288 => (352, 288),
            _ => (1920, 1080),
        }
    }

    /// Capture a photo: a synthetic frame at the preset size.
    /// Requires the session to be running and a photo output.
    pub fn capture_photo(&self) -> Result<CapturedPhoto, AVError> {
        if !self.running {
            return Err(AVError::NotRunning);
        }
        if !self.outputs.iter().any(|o| o == "photo") {
            return Err(AVError::MissingOutput("photo".to_string()));
        }
        let (width, height) = self.photo_dimensions();
        Ok(CapturedPhoto {
            width,
            height,
            pixels: video::synthetic_rgb(0, width, height),
            preset: format!("{:?}", self.preset),
        })
    }

    /// Capture one video frame from the running session. The
    /// frame index advances with every capture; the pixels are
    /// synthetic, computed from the index.
    pub fn capture_frame(&mut self) -> Result<VideoFrame, AVError> {
        if !self.running {
            return Err(AVError::NotRunning);
        }
        if !self.outputs.iter().any(|o| o == "video") {
            return Err(AVError::MissingOutput("video".to_string()));
        }
        let (width, height) = self.photo_dimensions();
        let index = self.frame_index;
        self.frame_index += 1;
        Ok(VideoFrame {
            index,
            time: index as f64 / 30.0,
            width,
            height,
            pixels: video::synthetic_rgb(index, width, height),
        })
    }
}

impl Default for AVCaptureSession {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one_second_mono() -> AVAudioPlayer {
        AVAudioPlayer::new_pcm(vec![0i16; 44100], 44100, 1).unwrap()
    }

    #[test]
    fn audio_session_defaults_and_activation() {
        let mut session = AVAudioSession::new();
        assert_eq!(session.category, AudioSessionCategory::SoloAmbient);
        assert_eq!(session.mode, "default");
        assert!(!session.is_active());
        session.set_category(AudioSessionCategory::Playback);
        session.set_mode("moviePlayback");
        session.set_active(true);
        assert!(session.is_active());
        assert_eq!(session.category, AudioSessionCategory::Playback);
        assert_eq!(session.mode, "moviePlayback");
        session.set_active(false);
        assert!(!session.is_active());
    }

    #[test]
    fn player_duration_comes_from_sample_count() {
        assert_eq!(one_second_mono().duration(), 1.0);
        let stereo = AVAudioPlayer::new_pcm(vec![0i16; 88200], 44100, 2).unwrap();
        assert_eq!(stereo.duration(), 1.0);
        assert_eq!(stereo.channels(), 2);
        let half = AVAudioPlayer::new_pcm(vec![0i16; 22050], 44100, 1).unwrap();
        assert_eq!(half.duration(), 0.5);
    }

    #[test]
    fn player_rejects_bad_buffers() {
        assert!(matches!(
            AVAudioPlayer::new_pcm(vec![0i16; 100], 0, 1),
            Err(AVError::InvalidSampleRate(0))
        ));
        assert!(matches!(
            AVAudioPlayer::new_pcm(vec![0i16; 100], 44100, 0),
            Err(AVError::InvalidChannels(0))
        ));
        assert!(matches!(
            AVAudioPlayer::new_pcm(vec![], 44100, 1),
            Err(AVError::EmptyBuffer)
        ));
    }

    #[test]
    fn player_play_pause_stop_positions() {
        let mut player = one_second_mono();
        assert!(player.prepare_to_play());
        assert!(player.play());
        assert!(player.is_playing());
        player.advance(0.5);
        assert!((player.current_time() - 0.5).abs() < 1e-9);
        player.pause();
        assert!(!player.is_playing());
        player.advance(0.5);
        assert!((player.current_time() - 0.5).abs() < 1e-9);
        player.play();
        player.advance(0.6);
        assert_eq!(player.current_time(), 1.0);
        assert!(!player.is_playing());
        player.stop();
        assert_eq!(player.current_time(), 0.0);
        assert!(!player.is_playing());
    }

    #[test]
    fn player_loops_wrap_and_stop() {
        let mut player = one_second_mono();
        player.set_number_of_loops(1);
        player.play();
        player.advance(1.5);
        assert!(player.is_playing());
        assert_eq!(player.loops_played(), 1);
        assert!((player.current_time() - 0.5).abs() < 1e-9);
        player.advance(0.6);
        assert_eq!(player.current_time(), 1.0);
        assert!(!player.is_playing());
    }

    #[test]
    fn player_infinite_loops_keep_playing() {
        let mut player = one_second_mono();
        player.set_number_of_loops(-1);
        player.play();
        player.advance(5.0);
        assert!(player.is_playing());
        assert!((player.current_time() - 0.0).abs() < 1e-9);
        assert_eq!(player.loops_played(), 5);
    }

    #[test]
    fn player_volume_and_pan_clamp() {
        let mut player = one_second_mono();
        player.set_volume(2.0);
        assert_eq!(player.volume(), 1.0);
        player.set_volume(-1.0);
        assert_eq!(player.volume(), 0.0);
        player.set_pan(2.0);
        assert_eq!(player.pan(), 1.0);
        player.set_current_time(5.0);
        assert_eq!(player.current_time(), 1.0);
    }

    #[test]
    fn player_item_status_and_player_seek() {
        let asset = AVAsset::new(
            10.0,
            vec![
                AVAssetTrack { id: 1, kind: TrackKind::Video, duration: 10.0 },
                AVAssetTrack { id: 2, kind: TrackKind::Audio, duration: 10.0 },
            ],
        );
        assert_eq!(asset.track_with_id(1).unwrap().kind, TrackKind::Video);
        assert_eq!(asset.tracks_of_kind(TrackKind::Audio).len(), 1);
        assert!(asset.track_with_id(99).is_err());
        let item = AVPlayerItem::new(asset);
        assert_eq!(item.status, PlayerStatus::ReadyToPlay);
        let mut player = AVPlayer::new(item);
        player.play().unwrap();
        assert!(player.is_playing());
        player.advance(3.0);
        assert!((player.current_time() - 3.0).abs() < 1e-9);
        player.seek(12.0);
        assert_eq!(player.current_time(), 10.0);
        player.seek(-1.0);
        assert_eq!(player.current_time(), 0.0);
        player.seek(9.0);
        player.advance(2.0);
        assert_eq!(player.current_time(), 10.0);
        assert!(!player.is_playing());
        assert_eq!(player.rate(), 0.0);
    }

    #[test]
    fn player_with_empty_asset_is_not_ready() {
        let item = AVPlayerItem::new(AVAsset::new(0.0, vec![]));
        assert_eq!(item.status, PlayerStatus::Failed);
        let mut player = AVPlayer::new(item);
        assert!(player.play().is_err());
    }

    #[test]
    fn capture_session_inputs_outputs_and_running() {
        let mut session = AVCaptureSession::new();
        assert_eq!(session.preset, CapturePreset::High);
        assert!(!session.is_running());
        assert!(session.can_add_input("back-camera"));
        session.add_input("back-camera").unwrap();
        assert!(!session.can_add_input("back-camera"));
        assert!(matches!(
            session.add_input("back-camera"),
            Err(AVError::DuplicateInput(_))
        ));
        assert!(matches!(session.add_input(""), Err(AVError::EmptyName)));
        session.add_output("video-out").unwrap();
        assert!(matches!(
            session.add_output("video-out"),
            Err(AVError::DuplicateOutput(_))
        ));
        session.set_preset(CapturePreset::Hd1920x1080);
        session.start_running();
        assert!(session.is_running());
        session.start_running();
        assert!(session.is_running());
        session.stop_running();
        assert!(!session.is_running());
        assert!(session.remove_input("back-camera"));
        assert!(!session.remove_input("back-camera"));
    }

    #[test]
    fn audio_session_routes_are_selectable() {
        let mut session = AVAudioSession::new();
        assert_eq!(
            *session.current_route(),
            AudioSessionRoute::BuiltInSpeaker
        );
        let routes = AVAudioSession::available_routes();
        assert_eq!(routes.len(), 3);
        session
            .set_route(AudioSessionRoute::AirPlay("Living Room TV".to_string()))
            .unwrap();
        assert_eq!(
            *session.current_route(),
            AudioSessionRoute::AirPlay("Living Room TV".to_string())
        );
        assert!(matches!(
            session.set_route(AudioSessionRoute::AirPlay("No Such TV".to_string())),
            Err(AVError::UnknownRoute(_))
        ));
    }

    #[test]
    fn player_observers_fire_and_video_frame_tracks_position() {
        let asset = AVAsset::new(
            42.0,
            vec![AVAssetTrack {
                id: 1,
                kind: TrackKind::Video,
                duration: 42.0,
            }],
        );
        let mut player = AVPlayer::new(AVPlayerItem::new(asset));
        player.set_video_track(AVVideoTrack::new(1, 1.0, 4, 3, 42));
        let obs = player.add_periodic_time_observer(5.0).unwrap();
        assert!(matches!(
            player.add_periodic_time_observer(0.0),
            Err(AVError::InvalidInterval(_))
        ));
        player.play().unwrap();
        player.advance(12.0);
        assert_eq!(player.observer_events(obs).unwrap(), &[5.0, 10.0]);
        assert_eq!(player.current_video_frame().unwrap().index, 12);
        player.seek(21.0);
        assert_eq!(player.current_video_frame().unwrap().index, 21);
        assert!(player.remove_time_observer(obs));
        assert!(player.observer_events(obs).is_err());
    }

    #[test]
    fn capture_photo_and_frames_need_a_running_session_with_outputs() {
        let mut session = AVCaptureSession::new();
        assert!(matches!(
            session.capture_photo(),
            Err(AVError::NotRunning)
        ));
        session.add_output("photo").unwrap();
        session.add_output("video").unwrap();
        session.set_preset(CapturePreset::Vga640x480);
        session.start_running();
        let photo = session.capture_photo().unwrap();
        assert_eq!((photo.width, photo.height), (640, 480));
        assert_eq!(photo.pixel(0, 0), Some([0, 0, 0]));
        assert_eq!(photo.pixel(1, 2), Some([1, 2, 3]));
        let first = session.capture_frame().unwrap();
        let second = session.capture_frame().unwrap();
        assert_eq!(first.index, 0);
        assert_eq!(second.index, 1);
        assert_ne!(first.pixels, second.pixels);
        assert_eq!(first.pixel(0, 0), Some([0, 0, 0]));
        assert_eq!(second.pixel(0, 0), Some([7, 13, 29]));
        session.stop_running();
        assert!(matches!(
            session.capture_frame(),
            Err(AVError::NotRunning)
        ));
    }

    #[test]
    fn capture_without_the_right_output_is_an_error() {
        let mut session = AVCaptureSession::new();
        session.add_output("photo").unwrap();
        session.start_running();
        assert!(matches!(
            session.capture_frame(),
            Err(AVError::MissingOutput(_))
        ));
    }
}

#[cfg(test)]
mod integration {
    use super::*;
    use foundation::{NSUndoManager, UIPasteboard};
    use std::cell::RefCell;
    use std::rc::Rc;

    #[test]
    fn video_player_pasteboard_undo_returns_42() {
        // 1. A video player seeks to 21 seconds; the frame at
        // that position is frame 21.
        let asset = AVAsset::new(
            42.0,
            vec![AVAssetTrack {
                id: 1,
                kind: TrackKind::Video,
                duration: 42.0,
            }],
        );
        let mut player = AVPlayer::new(AVPlayerItem::new(asset));
        player.set_video_track(AVVideoTrack::new(1, 1.0, 4, 3, 42));
        player.seek(21.0);
        let frame = player.current_video_frame().unwrap();
        assert_eq!(frame.index, 21);

        // 2. A pasteboard round-trips "21".
        let mut board = UIPasteboard::general();
        board.set_string("21");
        let pasted: i64 = board.string().unwrap().unwrap().parse().unwrap();
        assert_eq!(pasted, 21);

        // 3. An undo manager undoes an addition back to 21.
        let value = Rc::new(RefCell::new(21i64));
        let undo_value = Rc::clone(&value);
        let redo_value = Rc::clone(&value);
        let mut manager = NSUndoManager::new();
        *value.borrow_mut() += 21;
        manager.register_undo(
            "add 21",
            Box::new(move || *undo_value.borrow_mut() -= 21),
            Box::new(move || *redo_value.borrow_mut() += 21),
        );
        assert_eq!(*value.borrow(), 42);
        manager.undo().unwrap();
        assert_eq!(*value.borrow(), 21);

        // The flow returns 42: the frame index plus the
        // pasteboard number, gated on the undo landing on 21.
        assert_eq!(frame.index as i64 + pasted, 42);
    }
}
