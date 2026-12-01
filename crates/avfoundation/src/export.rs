//! AVFoundation round 4: export sessions, asset writers and
//! readers.
//!
//! Nothing here encodes or decodes media. An export session
//! moves progress over the asset duration on a caller-driven
//! clock; a writer counts the sample buffers it was handed and
//! reports the bytes they would occupy; a reader hands back the
//! samples the asset already holds. The numbers are real counts
//! over the data the caller supplied.

use super::{AVAsset, AVAssetTrack, AVError, TrackKind};

/// Export session status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AVAssetExportSessionStatus {
    Unknown,
    Waiting,
    Exporting,
    Completed,
    Failed,
    Cancelled,
}

/// `AVAssetExportSession`: export an asset to a file type.
/// Progress advances through `advance()` over the asset
/// duration, so tests drive it deterministically. The output
/// size is the asset duration times the preset bitrate.
#[derive(Debug, Clone)]
pub struct AVAssetExportSession {
    asset: AVAsset,
    preset: String,
    output_file_type: String,
    status: AVAssetExportSessionStatus,
    progress: f32,
    error: Option<String>,
}

impl AVAssetExportSession {
    pub fn new(asset: AVAsset, preset: &str, output_file_type: &str) -> Self {
        Self {
            asset,
            preset: preset.to_string(),
            output_file_type: output_file_type.to_string(),
            status: AVAssetExportSessionStatus::Unknown,
            progress: 0.0,
            error: None,
        }
    }

    pub fn preset(&self) -> &str {
        &self.preset
    }

    pub fn output_file_type(&self) -> &str {
        &self.output_file_type
    }

    pub fn status(&self) -> AVAssetExportSessionStatus {
        self.status
    }

    pub fn progress(&self) -> f32 {
        self.progress
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Start the export. A zero-duration asset fails at once.
    pub fn export(&mut self) -> Result<(), AVError> {
        if self.asset.duration <= 0.0 {
            self.status = AVAssetExportSessionStatus::Failed;
            self.error = Some("asset has no duration".to_string());
            return Err(AVError::ExportFailed("asset has no duration".to_string()));
        }
        self.status = AVAssetExportSessionStatus::Exporting;
        Ok(())
    }

    /// Move the export forward by `seconds`. Progress is the
    /// elapsed share of the asset duration; at 1.0 the export
    /// completes.
    pub fn advance(&mut self, seconds: f64) {
        if self.status != AVAssetExportSessionStatus::Exporting {
            return;
        }
        self.progress = ((self.progress as f64 + seconds / self.asset.duration) as f32).min(1.0);
        if self.progress >= 1.0 {
            self.status = AVAssetExportSessionStatus::Completed;
        }
    }

    pub fn cancel(&mut self) {
        if self.status == AVAssetExportSessionStatus::Exporting
            || self.status == AVAssetExportSessionStatus::Waiting
        {
            self.status = AVAssetExportSessionStatus::Cancelled;
        }
    }

    /// Bytes the export would write: duration times the preset
    /// bitrate. Presets map to 1, 2, 5, and 10 Mbit/s.
    pub fn estimated_output_bytes(&self) -> u64 {
        let bits_per_second: u64 = match self.preset.as_str() {
            "AVAssetExportPresetLowQuality" => 1_000_000,
            "AVAssetExportPresetMediumQuality" => 2_000_000,
            "AVAssetExportPresetHighestQuality" => 10_000_000,
            _ => 5_000_000,
        };
        (self.asset.duration * bits_per_second as f64 / 8.0) as u64
    }
}

/// Writer status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AVAssetWriterStatus {
    Unknown,
    Writing,
    Completed,
    Failed,
    Cancelled,
}

/// `AVAssetWriter`: collect sample buffers into named inputs.
/// `finish_writing` reports the bytes the buffers occupy: each
/// video frame is one 640x360 RGBA frame, each audio sample is
/// one 16-bit sample.
#[derive(Debug, Clone)]
pub struct AVAssetWriter {
    inputs: Vec<AVAssetTrack>,
    status: AVAssetWriterStatus,
    video_frames: u64,
    audio_samples: u64,
    error: Option<String>,
}

impl AVAssetWriter {
    pub fn new() -> Self {
        Self {
            inputs: Vec::new(),
            status: AVAssetWriterStatus::Unknown,
            video_frames: 0,
            audio_samples: 0,
            error: None,
        }
    }

    pub fn status(&self) -> AVAssetWriterStatus {
        self.status
    }

    pub fn add_input(&mut self, track: AVAssetTrack) -> Result<(), AVError> {
        if self.status != AVAssetWriterStatus::Unknown {
            return Err(AVError::NotStarted);
        }
        self.inputs.push(track);
        Ok(())
    }

    pub fn start_writing(&mut self) -> Result<(), AVError> {
        if self.inputs.is_empty() {
            self.status = AVAssetWriterStatus::Failed;
            self.error = Some("no inputs".to_string());
            return Err(AVError::ExportFailed("no inputs".to_string()));
        }
        self.status = AVAssetWriterStatus::Writing;
        Ok(())
    }

    /// Append one sample buffer to the named input. Video counts
    /// frames, audio counts samples.
    pub fn append_sample_buffer(&mut self, track_id: u32, count: u64) -> Result<(), AVError> {
        if self.status != AVAssetWriterStatus::Writing {
            return Err(AVError::NotStarted);
        }
        let track = self
            .inputs
            .iter()
            .find(|t| t.id == track_id)
            .ok_or(AVError::UnknownTrack(track_id))?;
        match track.kind {
            TrackKind::Video => self.video_frames += count,
            TrackKind::Audio => self.audio_samples += count,
            TrackKind::Text => {}
        }
        Ok(())
    }

    pub fn finish_writing(&mut self) -> Result<u64, AVError> {
        if self.status != AVAssetWriterStatus::Writing {
            return Err(AVError::NotStarted);
        }
        self.status = AVAssetWriterStatus::Completed;
        Ok(self.output_bytes())
    }

    pub fn output_bytes(&self) -> u64 {
        self.video_frames * 640 * 360 * 4 + self.audio_samples * 2
    }

    pub fn video_frames(&self) -> u64 {
        self.video_frames
    }

    pub fn audio_samples(&self) -> u64 {
        self.audio_samples
    }
}

impl Default for AVAssetWriter {
    fn default() -> Self {
        Self::new()
    }
}

/// Reader status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AVAssetReaderStatus {
    Unknown,
    Reading,
    Completed,
    Failed,
    Cancelled,
}

/// `AVAssetReader`: read an asset back track by track. The
/// samples are the track durations in seconds at 30 fps for
/// video and 44.1 kHz for audio, so the counts are exact.
#[derive(Debug, Clone)]
pub struct AVAssetReader {
    asset: AVAsset,
    status: AVAssetReaderStatus,
    read: Vec<(u32, u64)>,
}

impl AVAssetReader {
    pub fn new(asset: AVAsset) -> Self {
        Self {
            asset,
            status: AVAssetReaderStatus::Unknown,
            read: Vec::new(),
        }
    }

    pub fn status(&self) -> AVAssetReaderStatus {
        self.status
    }

    pub fn start_reading(&mut self) -> Result<(), AVError> {
        if !self.asset.is_loaded() {
            self.status = AVAssetReaderStatus::Failed;
            return Err(AVError::NotReady);
        }
        self.status = AVAssetReaderStatus::Reading;
        Ok(())
    }

    /// Read the next chunk from a track: at most `max_samples`
    /// samples, fewer at the end of the track.
    pub fn read_next(&mut self, track_id: u32, max_samples: u64) -> Result<u64, AVError> {
        if self.status != AVAssetReaderStatus::Reading {
            return Err(AVError::NotStarted);
        }
        let track = self.asset.track_with_id(track_id)?;
        let total = match track.kind {
            TrackKind::Video => (track.duration * 30.0) as u64,
            TrackKind::Audio => (track.duration * 44100.0) as u64,
            TrackKind::Text => track.duration as u64,
        };
        let already: u64 = self
            .read
            .iter()
            .filter(|(id, _)| *id == track_id)
            .map(|(_, n)| *n)
            .sum();
        let remaining = total.saturating_sub(already);
        let take = remaining.min(max_samples);
        self.read.push((track_id, take));
        if self
            .asset
            .tracks
            .iter()
            .all(|t| {
                let t_total = match t.kind {
                    TrackKind::Video => (t.duration * 30.0) as u64,
                    TrackKind::Audio => (t.duration * 44100.0) as u64,
                    TrackKind::Text => t.duration as u64,
                };
                let t_read: u64 = self
                    .read
                    .iter()
                    .filter(|(id, _)| *id == t.id)
                    .map(|(_, n)| *n)
                    .sum();
                t_read >= t_total
            })
        {
            self.status = AVAssetReaderStatus::Completed;
        }
        Ok(take)
    }

    pub fn samples_read(&self, track_id: u32) -> u64 {
        self.read
            .iter()
            .filter(|(id, _)| *id == track_id)
            .map(|(_, n)| *n)
            .sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asset() -> AVAsset {
        let mut a = AVAsset::new(
            10.0,
            vec![
                AVAssetTrack {
                    id: 1,
                    kind: TrackKind::Video,
                    duration: 10.0,
                },
                AVAssetTrack {
                    id: 2,
                    kind: TrackKind::Audio,
                    duration: 10.0,
                },
            ],
        );
        a.load();
        a
    }

    #[test]
    fn export_completes_over_the_duration() {
        let mut session = AVAssetExportSession::new(
            asset(),
            "AVAssetExportPresetMediumQuality",
            "com.apple.quicktime-movie",
        );
        session.export().unwrap();
        session.advance(4.0);
        assert_eq!(session.status(), AVAssetExportSessionStatus::Exporting);
        assert!((session.progress() - 0.4).abs() < 0.001);
        session.advance(6.0);
        assert_eq!(session.status(), AVAssetExportSessionStatus::Completed);
        assert_eq!(session.progress(), 1.0);
        assert_eq!(session.estimated_output_bytes(), 2_500_000);
    }

    #[test]
    fn export_of_zero_duration_asset_fails() {
        let mut session = AVAssetExportSession::new(
            AVAsset::new(0.0, vec![]),
            "AVAssetExportPresetLowQuality",
            "com.apple.quicktime-movie",
        );
        assert!(session.export().is_err());
        assert_eq!(session.status(), AVAssetExportSessionStatus::Failed);
    }

    #[test]
    fn export_cancel_stops_progress() {
        let mut session = AVAssetExportSession::new(
            asset(),
            "AVAssetExportPresetHighestQuality",
            "com.apple.quicktime-movie",
        );
        session.export().unwrap();
        session.advance(2.0);
        session.cancel();
        assert_eq!(session.status(), AVAssetExportSessionStatus::Cancelled);
        session.advance(8.0);
        assert_eq!(session.progress(), 0.2);
    }

    #[test]
    fn writer_counts_frames_and_samples() {
        let mut writer = AVAssetWriter::new();
        writer
            .add_input(AVAssetTrack {
                id: 1,
                kind: TrackKind::Video,
                duration: 10.0,
            })
            .unwrap();
        writer
            .add_input(AVAssetTrack {
                id: 2,
                kind: TrackKind::Audio,
                duration: 10.0,
            })
            .unwrap();
        writer.start_writing().unwrap();
        writer.append_sample_buffer(1, 30).unwrap();
        writer.append_sample_buffer(2, 44100).unwrap();
        let bytes = writer.finish_writing().unwrap();
        assert_eq!(writer.video_frames(), 30);
        assert_eq!(writer.audio_samples(), 44100);
        assert_eq!(bytes, 30 * 640 * 360 * 4 + 44100 * 2);
    }

    #[test]
    fn writer_rejects_append_before_start() {
        let mut writer = AVAssetWriter::new();
        writer
            .add_input(AVAssetTrack {
                id: 1,
                kind: TrackKind::Video,
                duration: 1.0,
            })
            .unwrap();
        assert!(writer.append_sample_buffer(1, 1).is_err());
        assert!(writer.finish_writing().is_err());
    }

    #[test]
    fn reader_reads_exact_sample_counts() {
        let mut reader = AVAssetReader::new(asset());
        reader.start_reading().unwrap();
        assert_eq!(reader.read_next(1, 100).unwrap(), 100);
        assert_eq!(reader.read_next(1, 100).unwrap(), 100);
        assert_eq!(reader.read_next(1, 100).unwrap(), 100);
        assert_eq!(reader.samples_read(1), 300);
        for _ in 0..10 {
            assert_eq!(reader.read_next(2, 44100).unwrap(), 44100);
        }
        assert_eq!(reader.samples_read(2), 441000);
        assert_eq!(reader.status(), AVAssetReaderStatus::Completed);
    }

    #[test]
    fn reader_requires_a_loaded_asset() {
        let mut reader = AVAssetReader::new(AVAsset::new(1.0, vec![]));
        assert!(reader.start_reading().is_err());
    }
}
