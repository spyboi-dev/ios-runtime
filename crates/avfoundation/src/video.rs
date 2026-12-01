//! Video playback, capture, and composition, round 2.
//!
//! Milestone 32. The video track is synthetic: every frame is
//! generated from its index with a fixed formula, so a test can
//! assert exact pixel values without a codec or a camera. No
//! media is decoded here and no sound is produced; `AVPlayer`
//! time still advances only through `advance()`.

use super::{AVAssetTrack, AVError};

/// One RGB frame. Pixel bytes are deterministic in the frame
/// index, so a test can check a frame without a decoder:
/// pixel (x, y) is `[(i*7+x)%256, (i*13+y)%256, (i*29+x+y)%256]`.
#[derive(Debug, Clone, PartialEq)]
pub struct VideoFrame {
    pub index: u32,
    pub time: f64,
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

/// Generate the synthetic RGB pixels for frame `index` at
/// `width` x `height`. Shared by video frames and captured
/// photos so both have the same deterministic content.
pub fn synthetic_rgb(index: u32, width: u32, height: u32) -> Vec<u8> {
    let count = (width as usize) * (height as usize);
    let mut pixels = Vec::with_capacity(count * 3);
    for y in 0..height {
        for x in 0..width {
            pixels.push(((index * 7 + x) % 256) as u8);
            pixels.push(((index * 13 + y) % 256) as u8);
            pixels.push(((index * 29 + x + y) % 256) as u8);
        }
    }
    pixels
}

impl VideoFrame {
    pub fn pixel(&self, x: u32, y: u32) -> Option<[u8; 3]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let at = ((y * self.width + x) * 3) as usize;
        Some([
            self.pixels[at],
            self.pixels[at + 1],
            self.pixels[at + 2],
        ])
    }
}

/// A synthetic video track: a frame rate, a size, and a frame
/// count. Duration comes from the frame count and rate.
#[derive(Debug, Clone)]
pub struct AVVideoTrack {
    pub id: u32,
    pub frame_rate: f64,
    pub width: u32,
    pub height: u32,
    pub frame_count: usize,
}

impl AVVideoTrack {
    pub fn new(id: u32, frame_rate: f64, width: u32, height: u32, frame_count: usize) -> Self {
        Self {
            id,
            frame_rate,
            width,
            height,
            frame_count,
        }
    }

    pub fn duration(&self) -> f64 {
        if self.frame_rate <= 0.0 {
            return 0.0;
        }
        self.frame_count as f64 / self.frame_rate
    }

    /// Generate frame `index`. The pixels are computed, not
    /// decoded, and identical on every call for the same index.
    pub fn frame_at(&self, index: u32) -> Result<VideoFrame, AVError> {
        if index as usize >= self.frame_count {
            return Err(AVError::UnknownFrame(index));
        }
        let pixels = synthetic_rgb(index, self.width, self.height);
        Ok(VideoFrame {
            index,
            time: index as f64 / self.frame_rate,
            width: self.width,
            height: self.height,
            pixels,
        })
    }

    /// The frame covering `time`, clamped to the last frame.
    pub fn frame_at_time(&self, time: f64) -> Result<VideoFrame, AVError> {
        if self.frame_count == 0 || self.frame_rate <= 0.0 {
            return Err(AVError::UnknownFrame(0));
        }
        let index = (time * self.frame_rate).floor() as u32;
        let index = index.min(self.frame_count as u32 - 1);
        self.frame_at(index)
    }
}

/// A photo captured from a capture session: one synthetic frame
/// at the session preset size, plus the preset it was taken with.
#[derive(Debug, Clone)]
pub struct CapturedPhoto {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
    pub preset: String,
}

impl CapturedPhoto {
    pub fn pixel(&self, x: u32, y: u32) -> Option<[u8; 3]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let at = ((y * self.width + x) * 3) as usize;
        Some([
            self.pixels[at],
            self.pixels[at + 1],
            self.pixels[at + 2],
        ])
    }
}

/// A composition of video and audio tracks. Export computes a
/// checksum over the first frame of every video track, so the
/// exported summary depends on the real track contents.
#[derive(Debug, Clone, Default)]
pub struct AVMediaComposition {
    pub video_tracks: Vec<AVVideoTrack>,
    pub audio_tracks: Vec<AVAssetTrack>,
}

impl AVMediaComposition {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_video_track(&mut self, track: AVVideoTrack) {
        self.video_tracks.push(track);
    }

    pub fn add_audio_track(&mut self, track: AVAssetTrack) {
        self.audio_tracks.push(track);
    }

    pub fn duration(&self) -> f64 {
        let video = self
            .video_tracks
            .iter()
            .map(|t| t.duration())
            .fold(0.0, f64::max);
        let audio = self
            .audio_tracks
            .iter()
            .map(|t| t.duration)
            .fold(0.0, f64::max);
        video.max(audio)
    }

    /// Export: the duration, the track counts, and a checksum
    /// over the first frame of each video track. No file is
    /// written; the summary is what the host verifies.
    pub fn export(&self) -> ExportedComposition {
        let mut checksum: u64 = 0;
        for track in &self.video_tracks {
            if let Ok(frame) = track.frame_at(0) {
                for byte in &frame.pixels {
                    checksum = checksum.wrapping_add(*byte as u64);
                }
            }
        }
        ExportedComposition {
            duration: self.duration(),
            video_tracks: self.video_tracks.len(),
            audio_tracks: self.audio_tracks.len(),
            frame_checksum: checksum,
        }
    }
}

/// The result of exporting a composition.
#[derive(Debug, Clone, PartialEq)]
pub struct ExportedComposition {
    pub duration: f64,
    pub video_tracks: usize,
    pub audio_tracks: usize,
    pub frame_checksum: u64,
}

/// A periodic time observer on an AVPlayer: an interval and the
/// times it fired at. The player drives it from `advance()`.
#[derive(Debug, Clone)]
pub struct TimeObserver {
    pub id: u32,
    pub interval: f64,
    pub next_fire: f64,
    pub fired: Vec<f64>,
}

impl TimeObserver {
    pub fn new(id: u32, interval: f64) -> Self {
        Self {
            id,
            interval,
            next_fire: interval,
            fired: Vec::new(),
        }
    }

    /// Fire for every interval boundary crossed while moving
    /// from `from` to `to`. Fires are recorded, not delivered
    /// to guest code: there is no guest callback here yet.
    pub fn tick(&mut self, from: f64, to: f64) {
        while self.next_fire <= to && self.next_fire > from {
            self.fired.push(self.next_fire);
            self.next_fire += self.interval;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TrackKind;

    fn track_30fps() -> AVVideoTrack {
        AVVideoTrack::new(1, 30.0, 4, 3, 90)
    }

    #[test]
    fn video_track_duration_and_frames_are_deterministic() {
        let track = track_30fps();
        assert!((track.duration() - 3.0).abs() < 1e-9);
        let a = track.frame_at(5).unwrap();
        let b = track.frame_at(5).unwrap();
        assert_eq!(a, b);
        assert_eq!(a.index, 5);
        assert!((a.time - 5.0 / 30.0).abs() < 1e-9);
        assert_eq!(a.pixel(0, 0), Some([35, 65, 145]));
        assert_eq!(a.pixel(1, 2), Some([36, 67, 148]));
        assert_eq!(a.pixel(4, 0), None);
        assert!(track.frame_at(90).is_err());
    }

    #[test]
    fn frame_at_time_clamps_to_the_last_frame() {
        let track = track_30fps();
        assert_eq!(track.frame_at_time(0.0).unwrap().index, 0);
        assert_eq!(track.frame_at_time(0.5).unwrap().index, 15);
        assert_eq!(track.frame_at_time(99.0).unwrap().index, 89);
    }

    #[test]
    fn composition_duration_is_the_longest_track_and_export_checksums_frames() {
        let mut comp = AVMediaComposition::new();
        comp.add_video_track(track_30fps());
        comp.add_audio_track(AVAssetTrack {
            id: 2,
            kind: TrackKind::Audio,
            duration: 10.0,
        });
        assert_eq!(comp.duration(), 10.0);
        let first = comp.export();
        let second = comp.export();
        assert_eq!(first, second);
        assert_eq!(first.video_tracks, 1);
        assert_eq!(first.audio_tracks, 1);
        assert!(first.frame_checksum > 0);
        let mut other = AVMediaComposition::new();
        other.add_video_track(AVVideoTrack::new(1, 30.0, 8, 6, 90));
        assert_ne!(other.export().frame_checksum, first.frame_checksum);
    }

    #[test]
    fn time_observer_fires_at_each_interval_boundary() {
        let mut obs = TimeObserver::new(1, 1.0);
        obs.tick(0.0, 0.5);
        assert!(obs.fired.is_empty());
        obs.tick(0.5, 2.5);
        assert_eq!(obs.fired, vec![1.0, 2.0]);
        obs.tick(2.5, 2.5);
        assert_eq!(obs.fired, vec![1.0, 2.0]);
        obs.tick(2.5, 3.0);
        assert_eq!(obs.fired, vec![1.0, 2.0, 3.0]);
    }
}
