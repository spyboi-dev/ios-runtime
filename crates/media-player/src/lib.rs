//! MediaPlayer: library queries and music-player playback state.
//!
//! Milestone 19. `MPMediaLibrary` keeps an in-memory catalog
//! behind the same authorization gate a real app meets: querying
//! while unauthorized is a typed error, not an empty result.
//! `MPMusicPlayerController` tracks playback state, queue,
//! volume, repeat and shuffle over in-memory items. No audio is
//! produced: there is no audio device on this VM, so playback
//! time advances through `advance()`, the same caller-driven
//! clock AVFoundation uses. A player with no queue, or a seek
//! past the end of the queue, is a typed error.

pub mod query;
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

pub use round4::{
    group_media4, query_media4, sort_items4, MediaGroup4, MediaGroupKey4, MediaPredicate4,
    MediaSortKey4, PlaylistRefresh4, SmartPlaylist4, SortDescriptor4,
};

pub use query::{
    MPMediaEntity, MPMediaItemArtwork, MPMediaItemCollection, MPMediaPlaylist, MPMediaQuery,
    MPMediaQueryPredicate, MPNowPlayingInfoCenter, MPRemoteCommand, MPRemoteCommandCenter,
    MPVolumeView, NowPlayingValue, QueryGrouping,
};
pub use round2::{
    LibraryStats, NowPlayingSnapshot, QueryBuilder, RemoteCommandLog, SmartPlaylistBuilder,
    VolumeController,
};
pub use round3::{
    ArtworkCache3, LibraryIndex3, PlaybackSession3, RemoteRouter3, RoutedCommand3,
};

use std::fmt;

/// What kind of media an item is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MPMediaType {
    Music,
    Podcast,
    AudioBook,
    Video,
}

/// One media item: metadata only, no audio bytes.
#[derive(Debug, Clone, PartialEq)]
pub struct MPMediaItem {
    pub id: u64,
    pub title: String,
    pub artist: String,
    pub album_title: String,
    pub genre: String,
    pub track_number: u32,
    pub duration_secs: f64,
    pub media_type: MPMediaType,
}

impl MPMediaItem {
    pub fn new(id: u64, title: &str, artist: &str, duration_secs: f64) -> Self {
        Self {
            id,
            title: title.to_string(),
            artist: artist.to_string(),
            album_title: String::new(),
            genre: String::new(),
            track_number: 0,
            duration_secs,
            media_type: MPMediaType::Music,
        }
    }
}

/// Media library authorization, as `MPMediaLibrary` reports it.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum MPMediaLibraryAuthorizationStatus {
    #[default]
    NotDetermined,
    Denied,
    Restricted,
    Authorized,
}

#[derive(Debug)]
pub enum MediaPlayerError {
    NotAuthorized,
    EmptyQueue,
    NoNowPlayingItem,
    InvalidVolume(f32),
    InvalidIndex(usize),
    UnknownItem(u64),
    InvalidArtwork(String),
}

impl fmt::Display for MediaPlayerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotAuthorized => write!(f, "media library access is not authorized"),
            Self::EmptyQueue => write!(f, "the playback queue is empty"),
            Self::NoNowPlayingItem => write!(f, "no item is playing"),
            Self::InvalidVolume(v) => write!(f, "volume {v} is outside 0.0-1.0"),
            Self::InvalidIndex(i) => write!(f, "queue index {i} is out of range"),
            Self::UnknownItem(id) => write!(f, "no media item with id {id}"),
            Self::InvalidArtwork(m) => write!(f, "invalid artwork: {m}"),
        }
    }
}

impl std::error::Error for MediaPlayerError {}

/// The device media library: an in-memory catalog.
#[derive(Debug, Default)]
pub struct MPMediaLibrary {
    authorization: MPMediaLibraryAuthorizationStatus,
    items: Vec<MPMediaItem>,
    next_id: u64,
}

impl MPMediaLibrary {
    pub fn new() -> Self {
        Self {
            authorization: MPMediaLibraryAuthorizationStatus::NotDetermined,
            items: Vec::new(),
            next_id: 1,
        }
    }

    pub fn authorization_status(&self) -> MPMediaLibraryAuthorizationStatus {
        self.authorization
    }

    /// The caller decides the authorization outcome: there is no
    /// system prompt on this runtime.
    pub fn set_authorization(
        &mut self,
        status: MPMediaLibraryAuthorizationStatus,
    ) {
        self.authorization = status;
    }

    pub fn add_item(&mut self, mut item: MPMediaItem) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        item.id = id;
        self.items.push(item);
        id
    }

    pub fn item(&self, id: u64) -> Option<&MPMediaItem> {
        self.items.iter().find(|i| i.id == id)
    }

    fn require_authorized(&self) -> Result<(), MediaPlayerError> {
        if self.authorization == MPMediaLibraryAuthorizationStatus::Authorized {
            Ok(())
        } else {
            Err(MediaPlayerError::NotAuthorized)
        }
    }

    /// All items, in insertion order.
    pub fn all_items(&self) -> Result<Vec<MPMediaItem>, MediaPlayerError> {
        self.require_authorized()?;
        Ok(self.items.clone())
    }

    /// Items of one media type.
    pub fn items_of_type(
        &self,
        media_type: MPMediaType,
    ) -> Result<Vec<MPMediaItem>, MediaPlayerError> {
        self.require_authorized()?;
        Ok(self
            .items
            .iter()
            .filter(|i| i.media_type == media_type)
            .cloned()
            .collect())
    }

    /// Items whose title contains `query`, case-insensitive.
    pub fn search_titles(&self, query: &str) -> Result<Vec<MPMediaItem>, MediaPlayerError> {
        self.require_authorized()?;
        let query = query.to_lowercase();
        Ok(self
            .items
            .iter()
            .filter(|i| i.title.to_lowercase().contains(&query))
            .cloned()
            .collect())
    }
}

/// Playback state, as `MPMusicPlayerController` reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MPMusicPlaybackState {
    Stopped,
    Playing,
    Paused,
    Interrupted,
    SeekingForward,
    SeekingBackward,
}

/// Repeat mode for the queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MPMusicRepeatMode {
    Off,
    One,
    All,
}

/// Shuffle mode for the queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MPMusicShuffleMode {
    Off,
    Songs,
    Albums,
}

/// Which player this is: the app's own queue, or the system one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MPMusicPlayerKind {
    Application,
    System,
}

/// A music player: queue, playback state, and a caller-driven
/// clock. `advance` moves playback time forward; reaching the end
/// of the current item moves to the next one, honoring repeat
/// mode, and stops at the end of the queue when repeat is off.
#[derive(Debug)]
pub struct MPMusicPlayerController {
    kind: MPMusicPlayerKind,
    queue: Vec<MPMediaItem>,
    index: Option<usize>,
    playback_state: MPMusicPlaybackState,
    current_playback_time: f64,
    volume: f32,
    repeat_mode: MPMusicRepeatMode,
    shuffle_mode: MPMusicShuffleMode,
    /// Shuffle order: queue positions in play order.
    shuffle_order: Vec<usize>,
    /// Position inside `shuffle_order` when shuffling.
    shuffle_pos: usize,
}

impl MPMusicPlayerController {
    pub fn application_music_player() -> Self {
        Self::new(MPMusicPlayerKind::Application)
    }

    pub fn system_music_player() -> Self {
        Self::new(MPMusicPlayerKind::System)
    }

    fn new(kind: MPMusicPlayerKind) -> Self {
        Self {
            kind,
            queue: Vec::new(),
            index: None,
            playback_state: MPMusicPlaybackState::Stopped,
            current_playback_time: 0.0,
            volume: 1.0,
            repeat_mode: MPMusicRepeatMode::Off,
            shuffle_mode: MPMusicShuffleMode::Off,
            shuffle_order: Vec::new(),
            shuffle_pos: 0,
        }
    }

    pub fn kind(&self) -> MPMusicPlayerKind {
        self.kind
    }

    pub fn playback_state(&self) -> MPMusicPlaybackState {
        self.playback_state
    }

    pub fn now_playing_item(&self) -> Option<&MPMediaItem> {
        self.index.and_then(|i| self.queue.get(i))
    }

    pub fn current_playback_time(&self) -> f64 {
        self.current_playback_time
    }

    pub fn volume(&self) -> f32 {
        self.volume
    }

    pub fn set_volume(&mut self, volume: f32) -> Result<(), MediaPlayerError> {
        if !(0.0..=1.0).contains(&volume) {
            return Err(MediaPlayerError::InvalidVolume(volume));
        }
        self.volume = volume;
        Ok(())
    }

    pub fn repeat_mode(&self) -> MPMusicRepeatMode {
        self.repeat_mode
    }

    pub fn set_repeat_mode(&mut self, mode: MPMusicRepeatMode) {
        self.repeat_mode = mode;
    }

    pub fn shuffle_mode(&self) -> MPMusicShuffleMode {
        self.shuffle_mode
    }

    /// Shuffle reorders deterministically (reverse queue order)
    /// so tests can assert the exact play order without a random
    /// source; turning it off restores queue order.
    pub fn set_shuffle_mode(&mut self, mode: MPMusicShuffleMode) {
        self.shuffle_mode = mode;
        match mode {
            MPMusicShuffleMode::Off => {
                self.shuffle_order.clear();
                self.shuffle_pos = 0;
            }
            _ => {
                self.shuffle_order = (0..self.queue.len()).rev().collect();
                self.shuffle_pos = self
                    .index
                    .map(|i| self.shuffle_order.iter().position(|&p| p == i).unwrap_or(0))
                    .unwrap_or(0);
            }
        }
    }

    /// Replace the queue. Playback stops; the first item becomes
    /// current when play starts.
    pub fn set_queue(&mut self, items: Vec<MPMediaItem>) {
        self.queue = items;
        self.index = None;
        self.playback_state = MPMusicPlaybackState::Stopped;
        self.current_playback_time = 0.0;
        self.shuffle_order.clear();
        self.shuffle_pos = 0;
    }

    pub fn queue(&self) -> &[MPMediaItem] {
        &self.queue
    }

    pub fn play(&mut self) -> Result<(), MediaPlayerError> {
        if self.queue.is_empty() {
            return Err(MediaPlayerError::EmptyQueue);
        }
        if self.index.is_none() {
            self.index = Some(self.shuffled_first());
            self.current_playback_time = 0.0;
        }
        self.playback_state = MPMusicPlaybackState::Playing;
        Ok(())
    }

    pub fn pause(&mut self) {
        if self.playback_state == MPMusicPlaybackState::Playing {
            self.playback_state = MPMusicPlaybackState::Paused;
        }
    }

    pub fn stop(&mut self) {
        self.playback_state = MPMusicPlaybackState::Stopped;
        self.current_playback_time = 0.0;
    }

    /// Seek within the current item; clamps to its duration.
    pub fn seek_to_time(&mut self, time: f64) -> Result<(), MediaPlayerError> {
        let item = self
            .now_playing_item()
            .ok_or(MediaPlayerError::NoNowPlayingItem)?;
        self.current_playback_time = time.clamp(0.0, item.duration_secs);
        Ok(())
    }

    pub fn skip_to_next_item(&mut self) -> Result<(), MediaPlayerError> {
        if self.queue.is_empty() {
            return Err(MediaPlayerError::EmptyQueue);
        }
        match self.next_index() {
            Some(next) => {
                self.index = Some(next);
                self.current_playback_time = 0.0;
                Ok(())
            }
            None => {
                self.stop();
                Ok(())
            }
        }
    }

    pub fn skip_to_previous_item(&mut self) -> Result<(), MediaPlayerError> {
        if self.queue.is_empty() {
            return Err(MediaPlayerError::EmptyQueue);
        }
        match self.prev_index() {
            Some(prev) => {
                self.index = Some(prev);
                self.current_playback_time = 0.0;
                Ok(())
            }
            None => {
                self.current_playback_time = 0.0;
                Ok(())
            }
        }
    }

    pub fn begin_seeking_forward(&mut self) {
        if self.playback_state == MPMusicPlaybackState::Playing {
            self.playback_state = MPMusicPlaybackState::SeekingForward;
        }
    }

    pub fn begin_seeking_backward(&mut self) {
        if self.playback_state == MPMusicPlaybackState::Playing {
            self.playback_state = MPMusicPlaybackState::SeekingBackward;
        }
    }

    pub fn end_seeking(&mut self) {
        if matches!(
            self.playback_state,
            MPMusicPlaybackState::SeekingForward | MPMusicPlaybackState::SeekingBackward
        ) {
            self.playback_state = MPMusicPlaybackState::Playing;
        }
    }

    fn shuffled_first(&self) -> usize {
        if self.shuffle_mode == MPMusicShuffleMode::Off || self.shuffle_order.is_empty() {
            0
        } else {
            self.shuffle_order[0]
        }
    }

    fn next_index(&mut self) -> Option<usize> {
        let current = self.index?;
        if self.shuffle_mode != MPMusicShuffleMode::Off && !self.shuffle_order.is_empty() {
            if self.shuffle_pos + 1 < self.shuffle_order.len() {
                self.shuffle_pos += 1;
                return Some(self.shuffle_order[self.shuffle_pos]);
            }
            if self.repeat_mode == MPMusicRepeatMode::All {
                self.shuffle_pos = 0;
                return Some(self.shuffle_order[0]);
            }
            return None;
        }
        if current + 1 < self.queue.len() {
            Some(current + 1)
        } else if self.repeat_mode == MPMusicRepeatMode::All {
            Some(0)
        } else {
            None
        }
    }

    fn prev_index(&mut self) -> Option<usize> {
        let current = self.index?;
        if self.shuffle_mode != MPMusicShuffleMode::Off && !self.shuffle_order.is_empty() {
            if self.shuffle_pos > 0 {
                self.shuffle_pos -= 1;
                return Some(self.shuffle_order[self.shuffle_pos]);
            }
            return None;
        }
        current.checked_sub(1)
    }

    /// Move playback time forward by `dt` seconds. While playing,
    /// time advances; reaching the end of the item moves to the
    /// next one (repeat One replays the same item), and running
    /// off the end of the queue stops playback.
    pub fn advance(&mut self, mut dt: f64) {
        if self.playback_state != MPMusicPlaybackState::Playing {
            return;
        }
        loop {
            let Some(item) = self.now_playing_item().cloned() else {
                self.stop();
                return;
            };
            let remaining = item.duration_secs - self.current_playback_time;
            if dt < remaining {
                self.current_playback_time += dt;
                return;
            }
            dt -= remaining;
            match self.repeat_mode {
                MPMusicRepeatMode::One => {
                    self.current_playback_time = 0.0;
                    if dt <= 0.0 {
                        return;
                    }
                }
                _ => match self.next_index() {
                    Some(next) => {
                        self.index = Some(next);
                        self.current_playback_time = 0.0;
                        if dt <= 0.0 {
                            return;
                        }
                    }
                    None => {
                        self.stop();
                        return;
                    }
                },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(title: &str, duration: f64) -> MPMediaItem {
        MPMediaItem::new(0, title, "Artist", duration)
    }

    #[test]
    fn library_gates_queries_behind_authorization() {
        let mut lib = MPMediaLibrary::new();
        lib.add_item(song("Blue", 180.0));
        assert!(lib.all_items().is_err());
        lib.set_authorization(MPMediaLibraryAuthorizationStatus::Denied);
        assert!(lib.all_items().is_err());
        lib.set_authorization(MPMediaLibraryAuthorizationStatus::Authorized);
        assert_eq!(lib.all_items().unwrap().len(), 1);
        assert_eq!(lib.search_titles("blu").unwrap().len(), 1);
        assert_eq!(lib.search_titles("red").unwrap().len(), 0);
        assert_eq!(
            lib.items_of_type(MPMediaType::Podcast).unwrap().len(),
            0
        );
    }

    #[test]
    fn library_assigns_ids_and_finds_items() {
        let mut lib = MPMediaLibrary::new();
        lib.set_authorization(MPMediaLibraryAuthorizationStatus::Authorized);
        let id = lib.add_item(song("Blue", 180.0));
        assert_eq!(lib.item(id).unwrap().title, "Blue");
        assert!(lib.item(id + 1).is_none());
    }

    #[test]
    fn player_plays_through_the_queue_and_stops() {
        let mut player = MPMusicPlayerController::application_music_player();
        assert!(player.play().is_err());
        player.set_queue(vec![song("One", 10.0), song("Two", 10.0)]);
        player.play().unwrap();
        assert_eq!(player.playback_state(), MPMusicPlaybackState::Playing);
        assert_eq!(player.now_playing_item().unwrap().title, "One");
        player.advance(10.0);
        assert_eq!(player.now_playing_item().unwrap().title, "Two");
        assert_eq!(player.current_playback_time(), 0.0);
        player.advance(10.0);
        assert_eq!(player.playback_state(), MPMusicPlaybackState::Stopped);
        assert_eq!(player.now_playing_item().unwrap().title, "Two");
    }

    #[test]
    fn player_repeat_all_loops_and_repeat_one_replays() {
        let mut player = MPMusicPlayerController::application_music_player();
        player.set_queue(vec![song("One", 10.0), song("Two", 10.0)]);
        player.set_repeat_mode(MPMusicRepeatMode::All);
        player.play().unwrap();
        player.advance(25.0);
        assert_eq!(player.now_playing_item().unwrap().title, "One");
        assert_eq!(player.current_playback_time(), 5.0);

        player.set_repeat_mode(MPMusicRepeatMode::One);
        player.advance(10.0);
        assert_eq!(player.now_playing_item().unwrap().title, "One");
        assert_eq!(player.current_playback_time(), 5.0);
    }

    #[test]
    fn player_pause_seek_skip_and_volume() {
        let mut player = MPMusicPlayerController::system_music_player();
        player.set_queue(vec![song("One", 100.0), song("Two", 100.0)]);
        player.play().unwrap();
        player.advance(30.0);
        player.pause();
        assert_eq!(player.playback_state(), MPMusicPlaybackState::Paused);
        player.advance(10.0);
        assert_eq!(player.current_playback_time(), 30.0);
        player.play().unwrap();
        player.seek_to_time(90.0).unwrap();
        player.seek_to_time(500.0).unwrap();
        assert_eq!(player.current_playback_time(), 100.0);
        player.skip_to_next_item().unwrap();
        assert_eq!(player.now_playing_item().unwrap().title, "Two");
        player.skip_to_previous_item().unwrap();
        assert_eq!(player.now_playing_item().unwrap().title, "One");
        assert!(player.set_volume(1.5).is_err());
        player.set_volume(0.5).unwrap();
        assert_eq!(player.volume(), 0.5);
    }

    #[test]
    fn player_shuffle_plays_in_reverse_order() {
        let mut player = MPMusicPlayerController::application_music_player();
        player.set_queue(vec![song("One", 10.0), song("Two", 10.0), song("Three", 10.0)]);
        player.set_shuffle_mode(MPMusicShuffleMode::Songs);
        player.play().unwrap();
        assert_eq!(player.now_playing_item().unwrap().title, "Three");
        player.skip_to_next_item().unwrap();
        assert_eq!(player.now_playing_item().unwrap().title, "Two");
        player.set_shuffle_mode(MPMusicShuffleMode::Off);
        player.skip_to_next_item().unwrap();
        assert_eq!(player.now_playing_item().unwrap().title, "Three");
    }

    #[test]
    fn player_seeking_states_round_trip() {
        let mut player = MPMusicPlayerController::application_music_player();
        player.set_queue(vec![song("One", 10.0)]);
        player.play().unwrap();
        player.begin_seeking_forward();
        assert_eq!(
            player.playback_state(),
            MPMusicPlaybackState::SeekingForward
        );
        player.end_seeking();
        assert_eq!(player.playback_state(), MPMusicPlaybackState::Playing);
        player.begin_seeking_backward();
        assert_eq!(
            player.playback_state(),
            MPMusicPlaybackState::SeekingBackward
        );
        player.end_seeking();
        assert_eq!(player.playback_state(), MPMusicPlaybackState::Playing);
    }
}
