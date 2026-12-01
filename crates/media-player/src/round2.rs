//! MediaPlayer round 3: library stats, a chainable query
//! builder, smart playlists, now-playing snapshots, remote
//! command logging, and a volume controller.
//!
//! Milestone 64. All of these read the state the library, the
//! player, and the now-playing center already keep; nothing here
//! produces audio. Playback time still advances through the
//! caller-driven clock on `MPMusicPlayerController`.

use crate::query::{MPNowPlayingInfoCenter, MPRemoteCommand, MPVolumeView, NowPlayingValue};
use crate::{MPMediaItem, MPMediaLibrary, MPMediaPlaylist, MPMediaType, MediaPlayerError};
use std::collections::HashMap;

/// Totals over an authorized library.
#[derive(Debug)]
pub struct LibraryStats {
    items: Vec<MPMediaItem>,
}

impl LibraryStats {
    /// Reads the library now; unauthorized is a typed error.
    pub fn from_library(library: &MPMediaLibrary) -> Result<Self, MediaPlayerError> {
        Ok(Self {
            items: library.all_items()?,
        })
    }

    pub fn item_count(&self) -> usize {
        self.items.len()
    }

    /// Total playback time in seconds.
    pub fn total_duration(&self) -> f64 {
        self.items.iter().map(|i| i.duration_secs).sum()
    }

    /// Item counts per media type.
    pub fn count_by_type(&self) -> HashMap<MPMediaType, usize> {
        let mut counts = HashMap::new();
        for item in &self.items {
            *counts.entry(item.media_type).or_insert(0) += 1;
        }
        counts
    }

    /// Item counts per genre, skipping items with no genre.
    pub fn count_by_genre(&self) -> HashMap<String, usize> {
        let mut counts = HashMap::new();
        for item in self.items.iter().filter(|i| !i.genre.is_empty()) {
            *counts.entry(item.genre.clone()).or_insert(0) += 1;
        }
        counts
    }

    /// The `n` artists with the most items, most first. Ties
    /// break alphabetically so the order is deterministic.
    pub fn top_artists(&self, n: usize) -> Vec<(String, usize)> {
        let mut counts: HashMap<String, usize> = HashMap::new();
        for item in self.items.iter().filter(|i| !i.artist.is_empty()) {
            *counts.entry(item.artist.clone()).or_insert(0) += 1;
        }
        let mut ranked: Vec<(String, usize)> = counts.into_iter().collect();
        ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        ranked.truncate(n);
        ranked
    }

    /// The longest item, if any.
    pub fn longest_item(&self) -> Option<&MPMediaItem> {
        self.items
            .iter()
            .max_by(|a, b| a.duration_secs.partial_cmp(&b.duration_secs).unwrap())
    }
}

/// A chainable query over a fixed list of items: filters stack,
/// `execute` returns the survivors in library order.
#[derive(Debug, Default)]
pub struct QueryBuilder {
    items: Vec<MPMediaItem>,
    genre: Option<String>,
    artist: Option<String>,
    min_duration: Option<f64>,
    media_type: Option<MPMediaType>,
}

impl QueryBuilder {
    pub fn from_items(items: Vec<MPMediaItem>) -> Self {
        Self {
            items,
            ..Default::default()
        }
    }

    /// Build from an authorized library.
    pub fn from_library(library: &MPMediaLibrary) -> Result<Self, MediaPlayerError> {
        Ok(Self::from_items(library.all_items()?))
    }

    pub fn with_genre(mut self, genre: &str) -> Self {
        self.genre = Some(genre.to_string());
        self
    }

    pub fn with_artist(mut self, artist: &str) -> Self {
        self.artist = Some(artist.to_string());
        self
    }

    pub fn min_duration(mut self, secs: f64) -> Self {
        self.min_duration = Some(secs);
        self
    }

    pub fn of_type(mut self, media_type: MPMediaType) -> Self {
        self.media_type = Some(media_type);
        self
    }

    fn matches(&self, item: &MPMediaItem) -> bool {
        if let Some(genre) = &self.genre {
            if item.genre != *genre {
                return false;
            }
        }
        if let Some(artist) = &self.artist {
            if item.artist != *artist {
                return false;
            }
        }
        if let Some(min) = self.min_duration {
            if item.duration_secs < min {
                return false;
            }
        }
        if let Some(media_type) = self.media_type {
            if item.media_type != media_type {
                return false;
            }
        }
        true
    }

    pub fn execute(&self) -> Vec<MPMediaItem> {
        self.items
            .iter()
            .filter(|i| self.matches(i))
            .cloned()
            .collect()
    }

    pub fn count(&self) -> usize {
        self.execute().len()
    }
}

/// Builds a smart playlist from a query, capped at `limit`
/// items in query order.
#[derive(Debug)]
pub struct SmartPlaylistBuilder {
    query: QueryBuilder,
    limit: usize,
}

impl SmartPlaylistBuilder {
    pub fn new(query: QueryBuilder) -> Self {
        Self {
            query,
            limit: usize::MAX,
        }
    }

    pub fn limit(mut self, limit: usize) -> Self {
        self.limit = limit;
        self
    }

    pub fn build(&self, name: &str) -> MPMediaPlaylist {
        let mut playlist = MPMediaPlaylist::smart(name);
        for item in self.query.execute().into_iter().take(self.limit) {
            playlist.add_item(item);
        }
        playlist
    }
}

/// A snapshot of what is playing, read from the now-playing
/// center and one player item.
#[derive(Debug, Clone, PartialEq)]
pub struct NowPlayingSnapshot {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub elapsed_secs: f64,
    pub duration_secs: f64,
    pub playback_rate: f64,
}

impl NowPlayingSnapshot {
    /// Read title/artist/album/elapsed/rate from the center and
    /// the duration from the item. Missing keys read as empty.
    pub fn from_center(
        center: &MPNowPlayingInfoCenter,
        item: &MPMediaItem,
    ) -> Self {
        let text = |key: &str| match center.value(key) {
            Some(NowPlayingValue::Text(s)) => Some(s.clone()),
            _ => None,
        };
        let number = |key: &str| match center.value(key) {
            Some(NowPlayingValue::Number(n)) => *n,
            _ => 0.0,
        };
        Self {
            title: text("MPMediaItemPropertyTitle"),
            artist: text("MPMediaItemPropertyArtist"),
            album: text("MPMediaItemPropertyAlbumTitle"),
            elapsed_secs: number("MPNowPlayingInfoPropertyElapsedPlaybackTime"),
            duration_secs: item.duration_secs,
            playback_rate: number("MPNowPlayingInfoPropertyPlaybackRate"),
        }
    }

    /// Playback progress as a fraction of the duration; 0.0
    /// when the duration is zero.
    pub fn progress(&self) -> f64 {
        if self.duration_secs <= 0.0 {
            0.0
        } else {
            (self.elapsed_secs / self.duration_secs).clamp(0.0, 1.0)
        }
    }

    /// Playing right now: a positive rate.
    pub fn is_live(&self) -> bool {
        self.playback_rate > 0.0
    }
}

/// A log of remote-command invocations on a caller-driven clock:
/// which command, when, and how often.
#[derive(Debug, Default)]
pub struct RemoteCommandLog {
    entries: Vec<(String, f64)>,
}

impl RemoteCommandLog {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record one invocation of `name` at `at_secs`.
    pub fn record(&mut self, name: &str, at_secs: f64) {
        self.entries.push((name.to_string(), at_secs));
    }

    /// Invoke one command from the shared center and log it
    /// when it ran. The caller picks the command field
    /// (`center.play`, `center.pause`, and so on); this only
    /// logs, it does not register commands.
    pub fn invoke(
        &mut self,
        command: &mut MPRemoteCommand,
        name: &str,
        at_secs: f64,
    ) -> bool {
        let ran = command.invoke();
        if ran {
            self.record(name, at_secs);
        }
        ran
    }

    pub fn count_for(&self, name: &str) -> usize {
        self.entries.iter().filter(|(n, _)| n == name).count()
    }

    pub fn total(&self) -> usize {
        self.entries.len()
    }

    /// The last time `name` was invoked, if ever.
    pub fn last_invoked(&self, name: &str) -> Option<f64> {
        self.entries
            .iter()
            .rev()
            .find(|(n, _)| n == name)
            .map(|(_, t)| *t)
    }

    /// Command names in first-invocation order.
    pub fn names_in_order(&self) -> Vec<String> {
        let mut names = Vec::new();
        for (name, _) in &self.entries {
            if !names.contains(name) {
                names.push(name.clone());
            }
        }
        names
    }
}

/// Volume fades, mute, and a volume history over
/// `MPVolumeView`.
#[derive(Debug)]
pub struct VolumeController {
    view: MPVolumeView,
    muted: bool,
    remembered: f32,
    history: Vec<f32>,
}

impl VolumeController {
    pub fn new() -> Self {
        Self {
            view: MPVolumeView::new(),
            muted: false,
            remembered: 1.0,
            history: vec![1.0],
        }
    }

    pub fn volume(&self) -> f32 {
        self.view.volume()
    }

    /// Step the volume toward `target` in `steps` equal steps,
    /// recording every step. The final step lands exactly on
    /// the target.
    pub fn fade_to(&mut self, target: f32, steps: usize) -> Vec<f32> {
        let target = target.clamp(0.0, 1.0);
        let start = self.view.volume();
        let steps = steps.max(1);
        let mut out = Vec::with_capacity(steps);
        for i in 1..=steps {
            let value = start + (target - start) * (i as f32 / steps as f32);
            self.view.set_volume(value);
            self.history.push(value);
            out.push(value);
        }
        out
    }

    /// Silence the volume, remembering the current level.
    pub fn mute(&mut self) {
        if !self.muted {
            self.remembered = self.view.volume();
            self.muted = true;
            self.view.set_volume(0.0);
            self.history.push(0.0);
        }
    }

    /// Restore the volume from before `mute`.
    pub fn unmute(&mut self) {
        if self.muted {
            self.muted = false;
            self.view.set_volume(self.remembered);
            self.history.push(self.remembered);
        }
    }

    pub fn is_muted(&self) -> bool {
        self.muted
    }

    pub fn volume_history(&self) -> &[f32] {
        &self.history
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::query::MPRemoteCommandCenter;
    use crate::{MPMediaLibraryAuthorizationStatus, MPMusicPlayerController, MPMusicRepeatMode};

    fn song(title: &str, artist: &str, genre: &str, duration: f64) -> MPMediaItem {
        let mut item = MPMediaItem::new(0, title, artist, duration);
        item.genre = genre.to_string();
        item
    }

    fn authorized_library() -> MPMediaLibrary {
        let mut lib = MPMediaLibrary::new();
        lib.set_authorization(MPMediaLibraryAuthorizationStatus::Authorized);
        lib.add_item(song("Blue", "Ada", "Jazz", 180.0));
        lib.add_item(song("Red", "Ada", "Rock", 240.0));
        lib.add_item(song("Green", "Bo", "Jazz", 120.0));
        lib.add_item(song("Gold", "Bo", "Jazz", 300.0));
        lib
    }

    #[test]
    fn library_stats_totals_and_rankings() {
        let lib = authorized_library();
        let stats = LibraryStats::from_library(&lib).unwrap();
        assert_eq!(stats.item_count(), 4);
        assert!((stats.total_duration() - 840.0).abs() < 1e-9);
        assert_eq!(stats.count_by_type()[&MPMediaType::Music], 4);
        assert_eq!(stats.count_by_genre()["Jazz"], 3);
        assert_eq!(stats.count_by_genre()["Rock"], 1);
        assert_eq!(
            stats.top_artists(2),
            vec![("Ada".to_string(), 2), ("Bo".to_string(), 2)]
        );
        assert_eq!(stats.longest_item().unwrap().title, "Gold");
    }

    #[test]
    fn library_stats_refuse_unauthorized_library() {
        let lib = MPMediaLibrary::new();
        assert!(LibraryStats::from_library(&lib).is_err());
    }

    #[test]
    fn query_builder_filters_stack() {
        let lib = authorized_library();
        let all = QueryBuilder::from_library(&lib).unwrap();
        assert_eq!(all.count(), 4);
        let jazz = QueryBuilder::from_library(&lib)
            .unwrap()
            .with_genre("Jazz");
        assert_eq!(jazz.count(), 3);
        let long_jazz = QueryBuilder::from_library(&lib)
            .unwrap()
            .with_genre("Jazz")
            .min_duration(200.0);
        let items = long_jazz.execute();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].title, "Gold");
        let ada_rock = QueryBuilder::from_library(&lib)
            .unwrap()
            .with_artist("Ada")
            .of_type(MPMediaType::Music)
            .with_genre("Rock");
        assert_eq!(ada_rock.execute()[0].title, "Red");
    }

    #[test]
    fn smart_playlist_builder_caps_at_limit() {
        let lib = authorized_library();
        let query = QueryBuilder::from_library(&lib)
            .unwrap()
            .with_genre("Jazz");
        let playlist = SmartPlaylistBuilder::new(query).limit(2).build("Jazz Mix");
        assert_eq!(playlist.count(), 2);
        assert_eq!(playlist.items()[0].title, "Blue");
        assert_eq!(playlist.items()[1].title, "Green");
    }

    #[test]
    fn now_playing_snapshot_reads_center_and_progress() {
        let mut center = MPNowPlayingInfoCenter::default_center();
        center.set_now_playing_info(vec![
            (
                "MPMediaItemPropertyTitle".to_string(),
                NowPlayingValue::Text("Blue".to_string()),
            ),
            (
                "MPMediaItemPropertyArtist".to_string(),
                NowPlayingValue::Text("Ada".to_string()),
            ),
            (
                "MPNowPlayingInfoPropertyElapsedPlaybackTime".to_string(),
                NowPlayingValue::Number(90.0),
            ),
            (
                "MPNowPlayingInfoPropertyPlaybackRate".to_string(),
                NowPlayingValue::Number(1.0),
            ),
        ]);
        let item = song("Blue", "Ada", "Jazz", 180.0);
        let snapshot = NowPlayingSnapshot::from_center(&center, &item);
        assert_eq!(snapshot.title.as_deref(), Some("Blue"));
        assert_eq!(snapshot.artist.as_deref(), Some("Ada"));
        assert_eq!(snapshot.album, None);
        assert!((snapshot.progress() - 0.5).abs() < 1e-9);
        assert!(snapshot.is_live());
        let mut stopped = snapshot.clone();
        stopped.playback_rate = 0.0;
        assert!(!stopped.is_live());
        let zero = NowPlayingSnapshot {
            duration_secs: 0.0,
            ..snapshot
        };
        assert_eq!(zero.progress(), 0.0);
    }

    #[test]
    fn remote_command_log_records_and_counts() {
        let mut center = MPRemoteCommandCenter::shared();
        center.play.set_handler(Box::new(|| {}));
        center.pause.set_handler(Box::new(|| {}));
        center.next_track.enabled = false;
        let mut log = RemoteCommandLog::new();
        assert!(log.invoke(&mut center.play, "play", 1.0));
        assert!(log.invoke(&mut center.play, "play", 2.0));
        assert!(log.invoke(&mut center.pause, "pause", 3.0));
        // A disabled command does not run and is not logged.
        assert!(!log.invoke(&mut center.next_track, "next_track", 4.0));
        assert_eq!(log.count_for("play"), 2);
        assert_eq!(log.count_for("pause"), 1);
        assert_eq!(log.total(), 3);
        assert_eq!(log.last_invoked("play"), Some(2.0));
        assert_eq!(log.names_in_order(), vec!["play", "pause"]);
    }

    #[test]
    fn volume_controller_fades_mutes_and_restores() {
        let mut controller = VolumeController::new();
        assert_eq!(controller.volume(), 1.0);
        let steps = controller.fade_to(0.0, 4);
        assert_eq!(steps, vec![0.75, 0.5, 0.25, 0.0]);
        assert_eq!(controller.volume(), 0.0);
        controller.fade_to(0.8, 2);
        controller.mute();
        assert!(controller.is_muted());
        assert_eq!(controller.volume(), 0.0);
        controller.unmute();
        assert!(!controller.is_muted());
        assert_eq!(controller.volume(), 0.8);
        // A second mute is a no-op, so the remembered level stays.
        controller.mute();
        controller.mute();
        controller.unmute();
        assert_eq!(controller.volume(), 0.8);
        assert_eq!(controller.volume_history().len(), 1 + 4 + 2 + 1 + 1 + 1 + 1);
    }

    #[test]
    fn player_queue_drives_now_playing_snapshot() {
        let mut player = MPMusicPlayerController::application_music_player();
        player.set_queue(vec![song("One", "Ada", "Jazz", 10.0)]);
        player.set_repeat_mode(MPMusicRepeatMode::Off);
        player.play().unwrap();
        player.advance(4.0);
        let mut center = MPNowPlayingInfoCenter::default_center();
        center.set_elapsed_playback_time(player.current_playback_time());
        center.set_playback_rate(1.0);
        let item = player.now_playing_item().unwrap().clone();
        let snapshot = NowPlayingSnapshot::from_center(&center, &item);
        assert!((snapshot.progress() - 0.4).abs() < 1e-9);
        assert!(snapshot.is_live());
    }
}
