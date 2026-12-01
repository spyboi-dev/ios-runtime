//! Round 3: library round 3, playback round 3, remote round 3,
//! artwork round 3.
//!
//! The index reads through a real `MPMediaLibrary` (authorization
//! errors pass through), the playback session wraps a real
//! `MPMusicPlayerController` and accounts for every second it
//! plays, the remote router drives the player through a real
//! `MPRemoteCommandCenter`, and the artwork cache stores real
//! `MPMediaItemArtwork` pixels under a byte budget. No audio is
//! produced; playback time still advances through `advance()`.

use crate::query::{MPMediaItemArtwork, MPRemoteCommandCenter};
use crate::{
    MPMediaItem, MPMediaLibrary, MPMusicPlaybackState, MPMusicPlayerController, MediaPlayerError,
};
use std::collections::HashMap;

// ----------------------------------------------------------------
// Library round 3: an index over the catalog
// ----------------------------------------------------------------

/// An in-memory index over a media library snapshot: items by
/// artist, album, and genre, plus token search across title,
/// artist, and album. Building the index reads through the
/// library, so an unauthorized library is a typed error.
#[derive(Debug, Default)]
pub struct LibraryIndex3 {
    items: Vec<MPMediaItem>,
    by_artist: HashMap<String, Vec<u64>>,
    by_album: HashMap<String, Vec<u64>>,
    by_genre: HashMap<String, Vec<u64>>,
}

impl LibraryIndex3 {
    pub fn build(library: &MPMediaLibrary) -> Result<Self, MediaPlayerError> {
        let items = library.all_items()?;
        let mut index = Self {
            items,
            ..Self::default()
        };
        for item in &index.items {
            index
                .by_artist
                .entry(item.artist.to_lowercase())
                .or_default()
                .push(item.id);
            index
                .by_album
                .entry(item.album_title.to_lowercase())
                .or_default()
                .push(item.id);
            index
                .by_genre
                .entry(item.genre.to_lowercase())
                .or_default()
                .push(item.id);
        }
        Ok(index)
    }

    pub fn item_count(&self) -> usize {
        self.items.len()
    }

    pub fn artist_count(&self) -> usize {
        self.by_artist.len()
    }

    pub fn album_count(&self) -> usize {
        self.by_album.len()
    }

    fn lookup<'a>(&'a self, map: &'a HashMap<String, Vec<u64>>, key: &str) -> Vec<&'a MPMediaItem> {
        let Some(ids) = map.get(&key.to_lowercase()) else {
            return Vec::new();
        };
        ids.iter()
            .filter_map(|id| self.items.iter().find(|i| i.id == *id))
            .collect()
    }

    pub fn by_artist(&self, artist: &str) -> Vec<&MPMediaItem> {
        self.lookup(&self.by_artist, artist)
    }

    pub fn by_album(&self, album: &str) -> Vec<&MPMediaItem> {
        self.lookup(&self.by_album, album)
    }

    pub fn by_genre(&self, genre: &str) -> Vec<&MPMediaItem> {
        self.lookup(&self.by_genre, genre)
    }

    /// Items matching every whitespace-separated token of the
    /// query, each token a case-insensitive substring of the
    /// title, artist, or album.
    pub fn search_tokens(&self, query: &str) -> Vec<&MPMediaItem> {
        let tokens: Vec<String> = query
            .split_whitespace()
            .map(|t| t.to_lowercase())
            .collect();
        if tokens.is_empty() {
            return Vec::new();
        }
        self.items
            .iter()
            .filter(|item| {
                let haystack = format!(
                    "{} {} {}",
                    item.title.to_lowercase(),
                    item.artist.to_lowercase(),
                    item.album_title.to_lowercase()
                );
                tokens.iter().all(|t| haystack.contains(t.as_str()))
            })
            .collect()
    }

    /// Total duration of the indexed items, in seconds.
    pub fn total_duration(&self) -> f64 {
        self.items.iter().map(|i| i.duration_secs).sum()
    }
}

// ----------------------------------------------------------------
// Playback round 3: a session with listening accounting
// ----------------------------------------------------------------

/// A playback session over a real music player: history of items
/// started, seconds actually listened, completions (items played
/// to their end), and skips (items left early).
#[derive(Debug)]
pub struct PlaybackSession3 {
    player: MPMusicPlayerController,
    history: Vec<u64>,
    listened_secs: f64,
    completions: usize,
    skips: usize,
    play_counts: HashMap<u64, usize>,
    current_id: Option<u64>,
}

impl PlaybackSession3 {
    pub fn new(player: MPMusicPlayerController) -> Self {
        Self {
            player,
            history: Vec::new(),
            listened_secs: 0.0,
            completions: 0,
            skips: 0,
            play_counts: HashMap::new(),
            current_id: None,
        }
    }

    pub fn player(&self) -> &MPMusicPlayerController {
        &self.player
    }

    pub fn set_queue(&mut self, items: Vec<MPMediaItem>) {
        self.player.set_queue(items);
        self.current_id = None;
    }

    fn note_item_start(&mut self) {
        if self.player.playback_state() != MPMusicPlaybackState::Playing {
            return;
        }
        if let Some(item) = self.player.now_playing_item() {
            if self.current_id != Some(item.id) {
                self.current_id = Some(item.id);
                self.history.push(item.id);
                *self.play_counts.entry(item.id).or_insert(0) += 1;
            }
        }
    }

    pub fn play(&mut self) -> Result<(), MediaPlayerError> {
        self.player.play()?;
        self.note_item_start();
        Ok(())
    }

    pub fn pause(&mut self) {
        self.player.pause();
    }

    /// Skip forward. Leaving an unfinished item counts as a skip.
    pub fn skip_next(&mut self) -> Result<(), MediaPlayerError> {
        if let Some(item) = self.player.now_playing_item() {
            if self.player.current_playback_time() < item.duration_secs {
                self.skips += 1;
            }
        }
        self.player.skip_to_next_item()?;
        self.current_id = None;
        self.note_item_start();
        Ok(())
    }

    /// Advance playback, accounting every second. Steps are cut
    /// at item boundaries so completions are counted exactly,
    /// including when one advance crosses several items.
    pub fn advance(&mut self, mut dt: f64) {
        while dt > 0.0 && self.player.playback_state() == MPMusicPlaybackState::Playing {
            let Some(item) = self.player.now_playing_item().cloned() else {
                break;
            };
            let remaining = item.duration_secs - self.player.current_playback_time();
            if remaining <= 0.0 {
                // At the boundary: one zero-length step lets the
                // player move on (or stop) without looping here.
                self.player.advance(0.0);
                if self.player.now_playing_item().map(|i| i.id) == Some(item.id)
                    && self.player.playback_state() == MPMusicPlaybackState::Playing
                {
                    break;
                }
                continue;
            }
            let step = dt.min(remaining);
            self.player.advance(step);
            self.listened_secs += step;
            dt -= step;
            if step >= remaining {
                self.completions += 1;
                self.current_id = None;
                self.note_item_start();
            }
        }
    }

    pub fn history(&self) -> &[u64] {
        &self.history
    }

    pub fn listened_secs(&self) -> f64 {
        self.listened_secs
    }

    pub fn completions(&self) -> usize {
        self.completions
    }

    pub fn skips(&self) -> usize {
        self.skips
    }

    pub fn play_count(&self, item_id: u64) -> usize {
        self.play_counts.get(&item_id).copied().unwrap_or(0)
    }

    /// Fraction of started items played to their end.
    pub fn completion_rate(&self) -> f64 {
        if self.history.is_empty() {
            return 0.0;
        }
        self.completions as f64 / self.history.len() as f64
    }
}

// ----------------------------------------------------------------
// Remote round 3: routing remote commands to the player
// ----------------------------------------------------------------

/// One routed remote command: what ran, whether it applied, and
/// the player state it left behind.
#[derive(Debug, Clone, PartialEq)]
pub struct RoutedCommand3 {
    pub command: &'static str,
    pub applied: bool,
    pub state_after: MPMusicPlaybackState,
}

/// Routes `MPRemoteCommandCenter` commands to a music player:
/// play, pause, toggle, next, previous, ±10 s seeks, and
/// absolute position changes. A disabled command does not apply;
/// every attempt is logged.
#[derive(Debug)]
pub struct RemoteRouter3 {
    pub center: MPRemoteCommandCenter,
    log: Vec<RoutedCommand3>,
}

impl Default for RemoteRouter3 {
    fn default() -> Self {
        Self::new()
    }
}

impl RemoteRouter3 {
    pub fn new() -> Self {
        Self {
            center: MPRemoteCommandCenter::shared(),
            log: Vec::new(),
        }
    }

    pub fn log(&self) -> &[RoutedCommand3] {
        &self.log
    }

    fn record(&mut self, command: &'static str, applied: bool, player: &MPMusicPlayerController) {
        self.log.push(RoutedCommand3 {
            command,
            applied,
            state_after: player.playback_state(),
        });
    }

    pub fn press_play(&mut self, player: &mut MPMusicPlayerController) -> bool {
        let applied = self.center.play.invoke() && player.play().is_ok();
        self.record("play", applied, player);
        applied
    }

    pub fn press_pause(&mut self, player: &mut MPMusicPlayerController) -> bool {
        let applied = self.center.pause.invoke();
        if applied {
            player.pause();
        }
        self.record("pause", applied, player);
        applied
    }

    pub fn press_toggle(&mut self, player: &mut MPMusicPlayerController) -> bool {
        let applied = self.center.toggle_play_pause.invoke();
        if applied {
            if player.playback_state() == MPMusicPlaybackState::Playing {
                player.pause();
            } else {
                let _ = player.play();
            }
        }
        self.record("toggle", applied, player);
        applied
    }

    pub fn press_next(&mut self, player: &mut MPMusicPlayerController) -> bool {
        let applied = self.center.next_track.invoke() && player.skip_to_next_item().is_ok();
        self.record("next", applied, player);
        applied
    }

    pub fn press_previous(&mut self, player: &mut MPMusicPlayerController) -> bool {
        let applied =
            self.center.previous_track.invoke() && player.skip_to_previous_item().is_ok();
        self.record("previous", applied, player);
        applied
    }

    pub fn press_seek_forward(&mut self, player: &mut MPMusicPlayerController) -> bool {
        let applied = self.center.seek_forward.invoke()
            && player
                .seek_to_time(player.current_playback_time() + 10.0)
                .is_ok();
        self.record("seek_forward", applied, player);
        applied
    }

    pub fn press_seek_backward(&mut self, player: &mut MPMusicPlayerController) -> bool {
        let applied = self.center.seek_backward.invoke()
            && player
                .seek_to_time(player.current_playback_time() - 10.0)
                .is_ok();
        self.record("seek_backward", applied, player);
        applied
    }

    pub fn press_change_position(
        &mut self,
        player: &mut MPMusicPlayerController,
        position_secs: f64,
    ) -> bool {
        let applied = self.center.change_playback_position.invoke_with_value(Some(position_secs))
            && player.seek_to_time(position_secs).is_ok();
        self.record("change_position", applied, player);
        applied
    }

    pub fn applied_count(&self) -> usize {
        self.log.iter().filter(|e| e.applied).count()
    }
}

// ----------------------------------------------------------------
// Artwork round 3: a budgeted LRU cache
// ----------------------------------------------------------------

/// An artwork cache under a byte budget. Entries are full-size
/// artwork plus resized variants, keyed by (item id, width,
/// height); a full-size entry uses its own bounds as the key.
/// Least-recently-used entries are evicted to make room; an
/// artwork larger than the whole budget is refused.
#[derive(Debug)]
pub struct ArtworkCache3 {
    budget_bytes: usize,
    entries: Vec<((u64, u32, u32), MPMediaItemArtwork)>, // LRU first
    hits: usize,
    misses: usize,
    evictions: usize,
}

impl ArtworkCache3 {
    pub fn new(budget_bytes: usize) -> Self {
        Self {
            budget_bytes,
            entries: Vec::new(),
            hits: 0,
            misses: 0,
            evictions: 0,
        }
    }

    fn entry_bytes(artwork: &MPMediaItemArtwork) -> usize {
        artwork.image_data().len()
    }

    pub fn used_bytes(&self) -> usize {
        self.entries.iter().map(|(_, a)| Self::entry_bytes(a)).sum()
    }

    pub fn entry_count(&self) -> usize {
        self.entries.len()
    }

    pub fn hits(&self) -> usize {
        self.hits
    }

    pub fn misses(&self) -> usize {
        self.misses
    }

    pub fn evictions(&self) -> usize {
        self.evictions
    }

    fn touch(&mut self, key: (u64, u32, u32)) -> Option<&MPMediaItemArtwork> {
        let position = self.entries.iter().position(|(k, _)| *k == key)?;
        let entry = self.entries.remove(position);
        self.entries.push(entry);
        self.entries.last().map(|(_, a)| a)
    }

    /// Insert artwork for an item at its own size. Returns false
    /// when the artwork alone exceeds the budget.
    pub fn insert(&mut self, item_id: u64, artwork: MPMediaItemArtwork) -> bool {
        let (w, h) = artwork.bounds();
        self.insert_keyed((item_id, w, h), artwork)
    }

    fn insert_keyed(&mut self, key: (u64, u32, u32), artwork: MPMediaItemArtwork) -> bool {
        let bytes = Self::entry_bytes(&artwork);
        if bytes > self.budget_bytes {
            return false;
        }
        self.entries.retain(|(k, _)| *k != key);
        while self.used_bytes() + bytes > self.budget_bytes {
            self.entries.remove(0);
            self.evictions += 1;
        }
        self.entries.push((key, artwork));
        true
    }

    pub fn get(&mut self, item_id: u64, width: u32, height: u32) -> Option<&MPMediaItemArtwork> {
        let key = (item_id, width, height);
        if self.entries.iter().any(|(k, _)| *k == key) {
            self.hits += 1;
            self.touch(key)
        } else {
            self.misses += 1;
            None
        }
    }

    /// The artwork for an item at (width, height): a cached
    /// variant when present, otherwise a nearest-neighbor resize
    /// of the cached full-size entry, cached for next time.
    pub fn resized(&mut self, item_id: u64, width: u32, height: u32) -> Option<MPMediaItemArtwork> {
        if let Some(hit) = self.get(item_id, width, height) {
            return Some(hit.clone());
        }
        let full_key = self
            .entries
            .iter()
            .find(|(k, _)| k.0 == item_id)
            .map(|(k, _)| *k)?;
        let resized = self.touch(full_key)?.image_with_size(width, height)?;
        self.insert_keyed((item_id, width, height), resized.clone());
        Some(resized)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MPMediaLibraryAuthorizationStatus, MPMediaType, MPMusicRepeatMode};

    fn library_with_songs() -> MPMediaLibrary {
        let mut library = MPMediaLibrary::new();
        library.set_authorization(MPMediaLibraryAuthorizationStatus::Authorized);
        let mut a = MPMediaItem::new(0, "Blue Sky", "The Waves", 180.0);
        a.album_title = "Ocean".to_string();
        a.genre = "Rock".to_string();
        let mut b = MPMediaItem::new(0, "Blue Moon", "The Waves", 200.0);
        b.album_title = "Ocean".to_string();
        b.genre = "Rock".to_string();
        let mut c = MPMediaItem::new(0, "Green Fields", "Solo Act", 150.0);
        c.album_title = "Meadows".to_string();
        c.genre = "Folk".to_string();
        c.media_type = MPMediaType::Music;
        library.add_item(a);
        library.add_item(b);
        library.add_item(c);
        library
    }

    fn queue_of(durations: &[f64]) -> Vec<MPMediaItem> {
        durations
            .iter()
            .enumerate()
            .map(|(i, d)| MPMediaItem::new(i as u64 + 1, &format!("Song {}", i + 1), "Artist", *d))
            .collect()
    }

    #[test]
    fn library_index_groups_and_searches() {
        let library = library_with_songs();
        let index = LibraryIndex3::build(&library).unwrap();
        assert_eq!(index.item_count(), 3);
        assert_eq!(index.artist_count(), 2);
        assert_eq!(index.album_count(), 2);
        assert_eq!(index.by_artist("the waves").len(), 2);
        assert_eq!(index.by_album("Ocean").len(), 2);
        assert_eq!(index.by_genre("folk").len(), 1);
        assert_eq!(index.by_genre("jazz").len(), 0);
        let hits = index.search_tokens("blue waves");
        assert_eq!(hits.len(), 2);
        assert_eq!(index.search_tokens("blue meadows").len(), 0);
        assert_eq!(index.search_tokens("").len(), 0);
        assert_eq!(index.total_duration(), 530.0);
    }

    #[test]
    fn library_index_requires_authorization() {
        let library = MPMediaLibrary::new();
        assert!(matches!(
            LibraryIndex3::build(&library),
            Err(MediaPlayerError::NotAuthorized)
        ));
    }

    #[test]
    fn playback_session_counts_completions_and_skips() {
        let mut session = PlaybackSession3::new(MPMusicPlayerController::application_music_player());
        session.set_queue(queue_of(&[10.0, 20.0, 30.0]));
        session.play().unwrap();
        session.advance(15.0); // finishes song 1, 5 s into song 2
        assert_eq!(session.completions(), 1);
        assert_eq!(session.listened_secs(), 15.0);
        assert_eq!(session.history(), &[1, 2]);
        session.skip_next().unwrap(); // leaves song 2 early
        assert_eq!(session.skips(), 1);
        assert_eq!(session.history(), &[1, 2, 3]);
        session.advance(30.0); // finishes song 3, queue ends
        assert_eq!(session.completions(), 2);
        assert_eq!(session.listened_secs(), 45.0);
        assert_eq!(session.player().playback_state(), MPMusicPlaybackState::Stopped);
        assert_eq!(session.play_count(2), 1);
        assert!((session.completion_rate() - 2.0 / 3.0).abs() < 1e-12);
    }

    #[test]
    fn playback_session_pause_stops_the_clock() {
        let mut session = PlaybackSession3::new(MPMusicPlayerController::application_music_player());
        session.set_queue(queue_of(&[100.0]));
        session.play().unwrap();
        session.advance(10.0);
        session.pause();
        session.advance(50.0);
        assert_eq!(session.listened_secs(), 10.0);
        assert_eq!(session.completions(), 0);
        session.play().unwrap();
        session.advance(90.0);
        assert_eq!(session.completions(), 1);
        assert_eq!(session.listened_secs(), 100.0);
        assert_eq!(session.history(), &[1]);
    }

    #[test]
    fn playback_session_repeat_one_counts_each_pass() {
        let mut player = MPMusicPlayerController::application_music_player();
        player.set_repeat_mode(MPMusicRepeatMode::One);
        let mut session = PlaybackSession3::new(player);
        session.set_queue(queue_of(&[10.0]));
        session.play().unwrap();
        session.advance(25.0);
        assert_eq!(session.completions(), 2);
        assert_eq!(session.listened_secs(), 25.0);
        // Each repeat-one replay is a fresh start of the item.
        assert_eq!(session.history(), &[1, 1, 1]);
        assert_eq!(session.play_count(1), 3);
        assert_eq!(session.player().current_playback_time(), 5.0);
    }

    #[test]
    fn remote_router_drives_the_player() {
        let mut player = MPMusicPlayerController::application_music_player();
        player.set_queue(queue_of(&[100.0, 100.0]));
        let mut router = RemoteRouter3::new();
        assert!(router.press_play(&mut player));
        assert_eq!(player.playback_state(), MPMusicPlaybackState::Playing);
        assert!(router.press_seek_forward(&mut player));
        assert_eq!(player.current_playback_time(), 10.0);
        assert!(router.press_change_position(&mut player, 55.0));
        assert_eq!(player.current_playback_time(), 55.0);
        assert!(router.press_next(&mut player));
        assert_eq!(player.now_playing_item().unwrap().id, 2);
        assert!(router.press_previous(&mut player));
        assert_eq!(player.now_playing_item().unwrap().id, 1);
        assert!(router.press_toggle(&mut player));
        assert_eq!(player.playback_state(), MPMusicPlaybackState::Paused);
        assert!(router.press_toggle(&mut player));
        assert_eq!(player.playback_state(), MPMusicPlaybackState::Playing);
        assert_eq!(router.applied_count(), 7);
        assert_eq!(router.log().len(), 7);
        assert_eq!(router.center.play.invocations(), 1);
        assert_eq!(router.center.change_playback_position.last_value(), Some(55.0));
    }

    #[test]
    fn remote_router_disabled_command_does_not_apply() {
        let mut player = MPMusicPlayerController::application_music_player();
        player.set_queue(queue_of(&[100.0]));
        let mut router = RemoteRouter3::new();
        router.center.play.enabled = false;
        assert!(!router.press_play(&mut player));
        assert_eq!(player.playback_state(), MPMusicPlaybackState::Stopped);
        assert_eq!(router.applied_count(), 0);
        assert_eq!(router.log()[0].command, "play");
        assert!(!router.log()[0].applied);
        // Seek clamps at the item end through the player's seek.
        router.center.play.enabled = true;
        assert!(router.press_play(&mut player));
        for _ in 0..12 {
            router.press_seek_forward(&mut player);
        }
        assert_eq!(player.current_playback_time(), 100.0);
    }

    #[test]
    fn artwork_cache_evicts_lru_under_budget() {
        // Each 10x10 artwork is 400 bytes; budget holds two.
        let mut cache = ArtworkCache3::new(800);
        assert!(cache.insert(1, MPMediaItemArtwork::solid(10, 10, [255, 0, 0, 255])));
        assert!(cache.insert(2, MPMediaItemArtwork::solid(10, 10, [0, 255, 0, 255])));
        assert_eq!(cache.used_bytes(), 800);
        // Touch 1 so 2 becomes the LRU victim.
        assert!(cache.get(1, 10, 10).is_some());
        assert!(cache.insert(3, MPMediaItemArtwork::solid(10, 10, [0, 0, 255, 255])));
        assert_eq!(cache.evictions(), 1);
        assert!(cache.get(2, 10, 10).is_none());
        assert!(cache.get(1, 10, 10).is_some());
        assert!(cache.get(3, 10, 10).is_some());
        assert_eq!(cache.hits(), 3);
        assert_eq!(cache.misses(), 1);
        // Oversized artwork is refused outright.
        assert!(!cache.insert(4, MPMediaItemArtwork::solid(100, 100, [0, 0, 0, 255])));
        assert_eq!(cache.entry_count(), 2);
    }

    #[test]
    fn artwork_cache_resized_variants() {
        let mut cache = ArtworkCache3::new(10_000);
        cache.insert(1, MPMediaItemArtwork::solid(20, 20, [10, 20, 30, 255]));
        let thumb = cache.resized(1, 5, 5).unwrap();
        assert_eq!(thumb.bounds(), (5, 5));
        assert_eq!(thumb.pixel_at(0, 0), Some([10, 20, 30, 255]));
        assert_eq!(cache.entry_count(), 2);
        // Second request is a cache hit on the variant.
        let hits_before = cache.hits();
        assert!(cache.resized(1, 5, 5).is_some());
        assert_eq!(cache.hits(), hits_before + 1);
        assert!(cache.resized(99, 5, 5).is_none());
    }
}
