//! AVFoundation round 2: controllers over the round-1 playback,
//! capture, composition, export, engine, recorder, speech, and
//! route types.
//!
//! Everything runs on a caller-driven clock. A video track reader
//! walks frames by time, an audio session manager configures and
//! activates the session, a capture controller runs a session
//! through setup and photo/frame capture, a composition exporter
//! steps an export to completion, an engine graph wires nodes in
//! order, a recorder session records, pauses, and resumes, a
//! speech queue speaks utterances in order, a route picker
//! controller presents and picks routes, and a queue controller
//! plays a list of items to the end.

use super::engine::{AVAudioEngine, AVAudioMixerNode, AVAudioPlayerNode, AVAudioUnit};
use super::export::{AVAssetExportSession, AVAssetExportSessionStatus};
use super::queue::{AVPlayerLayer, AVQueuePlayer};
use super::recorder::{AVAudioRecorder, RecorderSettings};
use super::route_picker::AVRoutePickerView;
use super::speech::{AVSpeechSynthesizer, AVSpeechUtterance};
use super::video::{AVMediaComposition, AVVideoTrack, CapturedPhoto, VideoFrame};
use super::{
    AVAsset, AVAudioSession, AVCaptureSession, AVError, AVPlayer, AVPlayerItem,
    AudioSessionCategory, AudioSessionRoute, CapturePreset, PlayerStatus,
};

// ------------------------------------------------------------ video track reader

/// Walks an `AVVideoTrack` by time: frame indices in a range,
/// the thumbnail frame at a time, and the frame covering a time.
#[derive(Debug, Clone)]
pub struct VideoTrackReader {
    pub track: AVVideoTrack,
}

impl VideoTrackReader {
    pub fn new(track: AVVideoTrack) -> Self {
        Self { track }
    }

    /// Frame indices whose times fall in [start, end).
    pub fn frames_in_range(&self, start: f64, end: f64) -> Vec<u32> {
        let mut out = Vec::new();
        for i in 0..self.track.frame_count {
            let t = i as f64 / self.track.frame_rate;
            if t >= start && t < end {
                out.push(i as u32);
            }
        }
        out
    }

    /// The frame at a time, or the last frame past the end.
    pub fn frame_at_time(&self, time: f64) -> Result<VideoFrame, AVError> {
        self.track.frame_at_time(time)
    }

    /// A thumbnail is the frame nearest the middle of the track.
    pub fn thumbnail(&self) -> Result<VideoFrame, AVError> {
        let middle = self.track.duration() / 2.0;
        self.track.frame_at_time(middle)
    }

    pub fn frame_count(&self) -> usize {
        self.track.frame_count
    }
}

// ------------------------------------------------------------ audio session manager

/// Configures an `AVAudioSession` and activates it. Activation
/// with the Record category requires a route that can record;
/// the built-in speaker cannot, so the manager refuses it with
/// a typed error instead of silently activating.
#[derive(Debug, Clone)]
pub struct AudioSessionManager {
    pub session: AVAudioSession,
}

impl AudioSessionManager {
    pub fn new() -> Self {
        Self {
            session: AVAudioSession::new(),
        }
    }

    pub fn set_category(&mut self, category: AudioSessionCategory) {
        self.session.set_category(category);
    }

    pub fn set_mode(&mut self, mode: &str) {
        self.session.set_mode(mode);
    }

    pub fn activate(&mut self) -> Result<(), AVError> {
        match self.session.category {
            AudioSessionCategory::Record | AudioSessionCategory::PlayAndRecord => {
                // Recording needs an input route; the speaker-only
                // mock route cannot record.
                if self.session.route == AudioSessionRoute::BuiltInSpeaker {
                    return Err(AVError::UnknownRoute(
                        "built-in speaker cannot record".to_string(),
                    ));
                }
            }
            _ => {}
        }
        self.session.set_active(true);
        Ok(())
    }

    pub fn deactivate(&mut self) {
        self.session.set_active(false);
    }

    pub fn set_route(&mut self, route: AudioSessionRoute) -> Result<(), AVError> {
        self.session.set_route(route)
    }

    pub fn is_active(&self) -> bool {
        self.session.is_active()
    }
}

// ------------------------------------------------------------ capture controller

/// Runs an `AVCaptureSession` through setup, start, capture, and
/// stop. Photos and frames are counted; a capture while stopped
/// is a typed error from the session itself.
#[derive(Debug, Clone)]
pub struct CaptureController {
    pub session: AVCaptureSession,
    pub photos_taken: usize,
    pub frames_taken: usize,
}

impl CaptureController {
    pub fn new() -> Self {
        Self {
            session: AVCaptureSession::new(),
            photos_taken: 0,
            frames_taken: 0,
        }
    }

    /// Set up inputs and outputs for a preset, then start.
    pub fn setup_and_start(
        &mut self,
        preset: CapturePreset,
        inputs: &[&str],
        outputs: &[&str],
    ) -> Result<(), AVError> {
        self.session.set_preset(preset);
        for input in inputs {
            self.session.add_input(input)?;
        }
        for output in outputs {
            self.session.add_output(output)?;
        }
        self.session.start_running();
        Ok(())
    }

    pub fn capture_photo(&mut self) -> Result<CapturedPhoto, AVError> {
        let photo = self.session.capture_photo()?;
        self.photos_taken += 1;
        Ok(photo)
    }

    pub fn capture_frame(&mut self) -> Result<VideoFrame, AVError> {
        let frame = self.session.capture_frame()?;
        self.frames_taken += 1;
        Ok(frame)
    }

    pub fn stop(&mut self) {
        self.session.stop_running();
    }
}

// ------------------------------------------------------------ composition exporter

/// Exports an `AVMediaComposition` through an export session,
/// stepping the caller-driven clock one second at a time until
/// it completes. The progress log records one entry per step.
#[derive(Debug)]
pub struct CompositionExporter {
    pub composition: AVMediaComposition,
    pub progress_log: Vec<f32>,
}

impl CompositionExporter {
    pub fn new(composition: AVMediaComposition) -> Self {
        Self {
            composition,
            progress_log: Vec::new(),
        }
    }

    /// Run the export to completion. Returns the estimated output
    /// size in bytes.
    pub fn export_to_completion(
        &mut self,
        preset: &str,
        output_file_type: &str,
    ) -> Result<u64, AVError> {
        let asset = AVAsset::new(
            self.composition.duration(),
            self.composition.audio_tracks.clone(),
        );
        let mut session = AVAssetExportSession::new(asset, preset, output_file_type);
        session.export()?;
        while session.status() == AVAssetExportSessionStatus::Exporting {
            session.advance(1.0);
            self.progress_log.push(session.progress());
        }
        Ok(session.estimated_output_bytes())
    }

    pub fn steps(&self) -> usize {
        self.progress_log.len()
    }
}

// ------------------------------------------------------------ engine graph

/// Wires an `AVAudioEngine` graph: attach player, mixer, and
/// unit nodes in order, connect them in a chain, and start the
/// engine. The player node is driven through `advance`.
#[derive(Debug)]
pub struct EngineGraph {
    pub engine: AVAudioEngine,
    pub player: AVAudioPlayerNode,
    pub mixer: AVAudioMixerNode,
    pub unit: AVAudioUnit,
    node_ids: Vec<u32>,
}

impl EngineGraph {
    pub fn new(sample_rate: u32) -> Self {
        Self {
            engine: AVAudioEngine::new(),
            player: AVAudioPlayerNode::new(sample_rate),
            mixer: AVAudioMixerNode::new(),
            unit: AVAudioUnit::new("reverb"),
            node_ids: Vec::new(),
        }
    }

    /// Attach the three nodes and connect player -> mixer ->
    /// unit. Returns the node ids in chain order.
    pub fn build_chain(&mut self) -> Result<Vec<u32>, AVError> {
        let player_id = self.engine.attach("player");
        let mixer_id = self.engine.attach("mixer");
        let unit_id = self.engine.attach("unit");
        self.engine.connect(player_id, mixer_id)?;
        self.engine.connect(mixer_id, unit_id)?;
        self.node_ids = vec![player_id, mixer_id, unit_id];
        Ok(self.node_ids.clone())
    }

    pub fn start(&mut self) -> Result<(), AVError> {
        self.engine.start()
    }

    /// Schedule `samples` on the player node, play, and advance
    /// `seconds`. Returns the samples actually played.
    pub fn play_buffer(&mut self, samples: u64, seconds: f64) -> Result<u64, AVError> {
        self.player.schedule_buffer(samples);
        self.player.play()?;
        Ok(self.player.advance(seconds))
    }

    /// Mix two channel values through the mixer node.
    pub fn mix(&self, inputs: &[f32]) -> (f32, f32) {
        self.mixer.mix(inputs)
    }
}

// ------------------------------------------------------------ recorder session

/// Records with pauses: `record` starts, `pause`/`resume` gate
/// the clock, and `stop` ends it. Fed samples and advanced
/// silence both land in the buffer; peak power reads the buffer.
#[derive(Debug)]
pub struct RecorderSession {
    pub recorder: AVAudioRecorder,
    pub pauses: usize,
}

impl RecorderSession {
    pub fn new(settings: RecorderSettings) -> Result<Self, AVError> {
        Ok(Self {
            recorder: AVAudioRecorder::new(settings)?,
            pauses: 0,
        })
    }

    pub fn record(&mut self) -> bool {
        self.recorder.record()
    }

    pub fn pause(&mut self) {
        self.recorder.pause();
        self.pauses += 1;
    }

    pub fn resume(&mut self) {
        self.recorder.resume();
    }

    pub fn feed(&mut self, samples: &[i16]) {
        self.recorder.feed_samples(samples);
    }

    pub fn advance(&mut self, seconds: f64) {
        self.recorder.advance(seconds);
    }

    pub fn stop(&mut self) {
        self.recorder.stop();
    }

    pub fn sample_count(&self) -> usize {
        self.recorder.sample_count()
    }

    pub fn peak_power(&self) -> f32 {
        self.recorder.peak_power()
    }
}

// ------------------------------------------------------------ speech queue

/// Speaks utterances one at a time through a synthesizer,
/// finishing each before starting the next. The spoken log is
/// the order utterances actually finished.
#[derive(Debug)]
pub struct SpeechQueue {
    pub synthesizer: AVSpeechSynthesizer,
}

impl SpeechQueue {
    pub fn new() -> Self {
        Self {
            synthesizer: AVSpeechSynthesizer::new(),
        }
    }

    /// Speak every utterance in order. Returns the finished
    /// texts in order.
    pub fn speak_all(&mut self, utterances: Vec<AVSpeechUtterance>) -> Vec<String> {
        for utterance in utterances {
            self.synthesizer.speak(utterance);
        }
        while self.synthesizer.is_speaking() {
            self.synthesizer.finish_current();
        }
        self.synthesizer.spoken_texts().to_vec()
    }

    pub fn stop(&mut self) -> bool {
        self.synthesizer.stop_speaking()
    }
}

// ------------------------------------------------------------ route picker controller

/// Presents the route picker, picks a route, and dismisses it.
/// Picking an unknown route is a typed error from the picker.
#[derive(Debug)]
pub struct RoutePickerController {
    pub picker: AVRoutePickerView,
    pub picks: usize,
}

impl RoutePickerController {
    pub fn new() -> Self {
        Self {
            picker: AVRoutePickerView::new(),
            picks: 0,
        }
    }

    pub fn present_and_pick(&mut self, route: AudioSessionRoute) -> Result<(), AVError> {
        self.picker.present();
        let result = self.picker.select(route);
        if result.is_ok() {
            self.picks += 1;
        }
        self.picker.dismiss();
        result
    }

    pub fn selected_route(&self) -> &AudioSessionRoute {
        self.picker.selected_route()
    }
}

// ------------------------------------------------------------ queue controller

/// Plays an `AVQueuePlayer` list to the end on the caller-driven
/// clock, skipping items that fail to start. The played count is
/// the number of items whose duration fully elapsed.
#[derive(Debug)]
pub struct QueueController {
    pub player: AVQueuePlayer,
    pub layer: AVPlayerLayer,
    pub played: u32,
}

impl QueueController {
    pub fn new(items: Vec<AVPlayerItem>) -> Self {
        let mut layer = AVPlayerLayer::new();
        if let Some(first) = items.first() {
            layer.set_player(Some(AVPlayer::new(first.clone())));
        }
        Self {
            player: AVQueuePlayer::new(items),
            layer,
            played: 0,
        }
    }

    /// Play every item to its end. Returns the number of items
    /// that played through. `advance` already moves the queue to
    /// the next item when one finishes, so only failed items are
    /// skipped explicitly.
    pub fn play_all(&mut self) -> u32 {
        let total = self.player.item_count();
        let mut checked = 0;
        while checked < total {
            let Some(item) = self.player.current_item().cloned() else {
                break;
            };
            checked += 1;
            if item.status != PlayerStatus::ReadyToPlay {
                self.player.advance_to_next_item();
                continue;
            }
            if self.player.play().is_err() {
                self.player.advance_to_next_item();
                continue;
            }
            let duration = item.duration();
            self.player.advance(duration);
            self.played += 1;
        }
        self.played
    }

    pub fn current_video_frame(&self) -> Option<VideoFrame> {
        self.layer.current_frame()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AVAssetTrack, TrackKind};

    fn asset(duration: f64) -> AVAsset {
        AVAsset::new(
            duration,
            vec![AVAssetTrack {
                id: 1,
                kind: TrackKind::Video,
                duration,
            }],
        )
    }

    #[test]
    fn video_track_reader_walks_frames_by_time() {
        let track = AVVideoTrack::new(1, 30.0, 8, 8, 90);
        let reader = VideoTrackReader::new(track);
        assert_eq!(reader.frames_in_range(0.0, 1.0), (0..30).collect::<Vec<u32>>());
        assert_eq!(reader.frames_in_range(1.0, 2.0).len(), 30);
        let thumb = reader.thumbnail().unwrap();
        assert_eq!(thumb.index, 45);
        let frame = reader.frame_at_time(0.5).unwrap();
        assert_eq!(frame.index, 15);
        assert_eq!(reader.frame_count(), 90);
    }

    #[test]
    fn audio_session_manager_activates_and_refuses_record_on_speaker() {
        let mut manager = AudioSessionManager::new();
        manager.set_category(AudioSessionCategory::Playback);
        assert!(manager.activate().is_ok());
        assert!(manager.is_active());
        manager.deactivate();
        assert!(!manager.is_active());
        manager.set_category(AudioSessionCategory::Record);
        assert!(manager.activate().is_err());
        manager
            .set_route(AudioSessionRoute::Bluetooth("Headphones".to_string()))
            .unwrap();
        assert!(manager.activate().is_ok());
    }

    #[test]
    fn capture_controller_runs_setup_and_capture() {
        let mut controller = CaptureController::new();
        controller
            .setup_and_start(CapturePreset::Hd1920x1080, &["camera"], &["photo", "video"])
            .unwrap();
        let photo = controller.capture_photo().unwrap();
        assert_eq!((photo.width, photo.height), (1920, 1080));
        let frame = controller.capture_frame().unwrap();
        assert_eq!(frame.index, 0);
        let frame = controller.capture_frame().unwrap();
        assert_eq!(frame.index, 1);
        assert_eq!(controller.photos_taken, 1);
        assert_eq!(controller.frames_taken, 2);
        controller.stop();
        assert!(controller.capture_photo().is_err());
    }

    #[test]
    fn composition_exporter_steps_to_completion() {
        let mut composition = AVMediaComposition::new();
        composition.add_video_track(AVVideoTrack::new(1, 30.0, 8, 8, 300));
        let mut exporter = CompositionExporter::new(composition);
        let bytes = exporter
            .export_to_completion("AVAssetExportPresetMediumQuality", "com.apple.quicktime-movie")
            .unwrap();
        assert_eq!(exporter.steps(), 10);
        assert_eq!(bytes, 10 * 2_000_000 / 8);
        assert_eq!(*exporter.progress_log.last().unwrap(), 1.0);
    }

    #[test]
    fn engine_graph_builds_chain_and_plays() {
        let mut graph = EngineGraph::new(44100);
        let ids = graph.build_chain().unwrap();
        assert_eq!(ids.len(), 3);
        assert!(graph.start().is_ok());
        let played = graph.play_buffer(44100, 1.0).unwrap();
        assert_eq!(played, 44100);
        let (left, right) = graph.mix(&[0.5, 0.5]);
        assert!((left - right).abs() < 1e-6);
    }

    #[test]
    fn recorder_session_records_pauses_and_resumes() {
        let mut session =
            RecorderSession::new(RecorderSettings::default()).unwrap();
        assert!(session.record());
        session.feed(&[1000, -1000, 500]);
        session.advance(1.0);
        session.pause();
        session.resume();
        session.advance(1.0);
        session.stop();
        assert_eq!(session.pauses, 1);
        assert_eq!(session.sample_count(), 3 + 44100 * 2);
        assert!(session.peak_power() > -60.0);
    }

    #[test]
    fn speech_queue_speaks_in_order() {
        let mut queue = SpeechQueue::new();
        let texts = queue.speak_all(vec![
            AVSpeechUtterance::new("one"),
            AVSpeechUtterance::new("two"),
            AVSpeechUtterance::new("three"),
        ]);
        assert_eq!(texts, vec!["one", "two", "three"]);
        assert!(!queue.synthesizer.is_speaking());
    }

    #[test]
    fn route_picker_controller_picks_and_dismisses() {
        let mut controller = RoutePickerController::new();
        controller
            .present_and_pick(AudioSessionRoute::AirPlay("Living Room TV".to_string()))
            .unwrap();
        assert_eq!(controller.picks, 1);
        assert!(!controller.picker.is_presented());
        assert_eq!(
            controller.selected_route(),
            &AudioSessionRoute::AirPlay("Living Room TV".to_string())
        );
        assert!(controller
            .present_and_pick(AudioSessionRoute::AirPlay("Unknown TV".to_string()))
            .is_err());
    }

    #[test]
    fn queue_controller_plays_all_items() {
        let items = vec![
            AVPlayerItem::new(asset(10.0)),
            AVPlayerItem::new(asset(20.0)),
            AVPlayerItem::new(asset(5.0)),
        ];
        let mut controller = QueueController::new(items);
        assert_eq!(controller.play_all(), 3);
        assert_eq!(controller.player.items_played(), 3);
    }

    #[test]
    fn queue_controller_skips_failed_items() {
        let items = vec![
            AVPlayerItem::new(asset(10.0)),
            AVPlayerItem::new(asset(0.0)),
            AVPlayerItem::new(asset(5.0)),
        ];
        let mut controller = QueueController::new(items);
        assert_eq!(controller.play_all(), 2);
    }
}
