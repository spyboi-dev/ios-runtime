//! Media Player round 9: remote command center
//! routing with derived availability.
//!
//! Round 3 routes remote commands to the player with a
//! fixed ±10 s seek. A real `MPRemoteCommandCenter`
//! consumer needs more: which commands are even
//! available depends on the queue and the player state
//! (no queue disables everything, the last track has
//! no Next, a paused player has no Pause), skip
//! commands move by configurable intervals and report
//! chapter and item boundary outcomes, seek commands
//! are press-and-release with a scrub rate, and the
//! feedback commands (like, dislike, rating, bookmark)
//! carry per-item state. After every applied command
//! the now-playing info must reflect the player, or
//! the lock screen lies.
//!
//! `RemoteRouter9` derives a `CommandAvailability9`
//! from the player before every command and writes it
//! into the real `MPRemoteCommandCenter`'s enabled
//! flags (combined with any manual override from
//! `set_command_enabled9`), so a refused command is
//! refused by the command center itself: it does not
//! count an invocation and does not mutate the player.
//! Applied commands go through the center's `invoke`
//! path, so invocation counts are the center's own.
//! Skips and chapter math ride on `NowPlayingClock8`;
//! press-and-release seeking scrubs at a configurable
//! rate from the press position and lands on release.
//! Like/dislike/rating/bookmark are real
//! `MPRemoteCommand`s owned by the router, with
//! per-item state keyed by media id.
//!
//! Now-playing synchronization publishes title, artist,
//! album, duration, elapsed time, and playback rate
//! through `MPNowPlayingInfoCenter` after each applied
//! command, plus runtime-extension keys for like state,
//! rating, and bookmark count. A refused command
//! leaves the published info untouched.

use crate::query::{
    MPNowPlayingInfoCenter, MPRemoteCommand, MPRemoteCommandCenter, NowPlayingValue,
};
use crate::round8::{Chapter8, NowPlayingClock8, SkipOutcome8, DEFAULT_SKIP_INTERVAL_SECS8};
use crate::{MPMusicPlaybackState, MPMusicPlayerController, MPMusicRepeatMode};
use std::collections::HashMap;

/// Seconds into an item past which Previous restarts
/// the item instead of stepping to the previous one
/// (the chapter rule uses the same threshold through
/// `NowPlayingClock8`).
pub const PREVIOUS_RESTART_THRESHOLD_SECS9: f64 = 3.0;

/// Default press-and-release seek rate: playback
/// seconds per caller-clock second while held.
pub const DEFAULT_SEEK_RATE9: f64 = 4.0;

const EPSILON9: f64 = 1e-9;

/// One remote command the router routes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RemoteCommand9 {
    Play,
    Pause,
    TogglePlayPause,
    NextTrack,
    PreviousTrack,
    SkipForward,
    SkipBackward,
    SeekForward,
    SeekBackward,
    ChangePlaybackPosition,
    Like,
    Dislike,
    Rating,
    Bookmark,
}

/// Per-item feedback state from the like/dislike
/// commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LikeState9 {
    #[default]
    None,
    Liked,
    Disliked,
}

/// Why a command did not apply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal9 {
    /// The command is disabled for the current state
    /// (or by manual override).
    Disabled,
    /// The queue is empty.
    NoQueue,
    /// The queue has items but none is current.
    NoCurrentItem,
    /// The command's value was not usable (for
    /// example a non-finite position or rating).
    InvalidValue,
    /// A seek release arrived with no seek in flight.
    NotSeeking,
}

/// Which commands the current queue and player state
/// make available. Derived fresh from the player;
/// manual overrides combine on top in the router.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CommandAvailability9 {
    pub play: bool,
    pub pause: bool,
    pub toggle_play_pause: bool,
    pub next_track: bool,
    pub previous_track: bool,
    pub skip_forward: bool,
    pub skip_backward: bool,
    pub seek_forward: bool,
    pub seek_backward: bool,
    pub change_playback_position: bool,
    pub like: bool,
    pub dislike: bool,
    pub rating: bool,
    pub bookmark: bool,
}

impl CommandAvailability9 {
    pub fn is_enabled9(&self, command: RemoteCommand9) -> bool {
        match command {
            RemoteCommand9::Play => self.play,
            RemoteCommand9::Pause => self.pause,
            RemoteCommand9::TogglePlayPause => self.toggle_play_pause,
            RemoteCommand9::NextTrack => self.next_track,
            RemoteCommand9::PreviousTrack => self.previous_track,
            RemoteCommand9::SkipForward => self.skip_forward,
            RemoteCommand9::SkipBackward => self.skip_backward,
            RemoteCommand9::SeekForward => self.seek_forward,
            RemoteCommand9::SeekBackward => self.seek_backward,
            RemoteCommand9::ChangePlaybackPosition => self.change_playback_position,
            RemoteCommand9::Like => self.like,
            RemoteCommand9::Dislike => self.dislike,
            RemoteCommand9::Rating => self.rating,
            RemoteCommand9::Bookmark => self.bookmark,
        }
    }

    pub fn enabled_count9(&self) -> usize {
        [
            self.play,
            self.pause,
            self.toggle_play_pause,
            self.next_track,
            self.previous_track,
            self.skip_forward,
            self.skip_backward,
            self.seek_forward,
            self.seek_backward,
            self.change_playback_position,
            self.like,
            self.dislike,
            self.rating,
            self.bookmark,
        ]
        .iter()
        .filter(|enabled| **enabled)
        .count()
    }
}

fn current_index9(player: &MPMusicPlayerController) -> Option<usize> {
    let item = player.now_playing_item()?;
    player.queue().iter().position(|queued| queued.id == item.id)
}

fn has_next9(player: &MPMusicPlayerController) -> bool {
    match current_index9(player) {
        Some(index) => {
            index + 1 < player.queue().len() || player.repeat_mode() == MPMusicRepeatMode::All
        }
        None => false,
    }
}

/// Derive command availability from the player's
/// queue, current item, position, and state:
///
/// - an empty queue disables everything;
/// - a queue with no current item allows only Play
///   and Toggle (both start the first item);
/// - Play is available unless already playing (seeking
///   counts as playing), Pause only while playing;
/// - Next needs a following item or repeat-all;
/// - Previous needs a position past the start or a
///   preceding item (at the very start of the first
///   item there is nowhere to go);
/// - skip/seek forward need room ahead or a next
///   item, backward need position behind or a
///   previous item;
/// - position changes and feedback commands need a
///   current item with a positive duration (feedback
///   needs only the item).
pub fn command_availability9(player: &MPMusicPlayerController) -> CommandAvailability9 {
    let mut availability = CommandAvailability9::default();
    if player.queue().is_empty() {
        return availability;
    }
    availability.play = true;
    availability.toggle_play_pause = true;
    let Some(item) = player.now_playing_item() else {
        return availability;
    };
    let playing = matches!(
        player.playback_state(),
        MPMusicPlaybackState::Playing
            | MPMusicPlaybackState::SeekingForward
            | MPMusicPlaybackState::SeekingBackward
    );
    availability.play = !playing;
    availability.pause = playing;
    let index = current_index9(player).unwrap_or(0);
    let position = player.current_playback_time();
    let duration = item.duration_secs;
    let next = has_next9(player);
    let previous = index > 0;
    availability.next_track = next;
    availability.previous_track = previous || position > EPSILON9;
    availability.skip_forward = position < duration - EPSILON9 || next;
    availability.skip_backward = position > EPSILON9 || previous;
    availability.seek_forward = duration > 0.0 && position < duration - EPSILON9;
    availability.seek_backward = duration > 0.0 && position > EPSILON9;
    availability.change_playback_position = duration > 0.0;
    availability.like = true;
    availability.dislike = true;
    availability.rating = true;
    availability.bookmark = true;
    availability
}

/// What one routed command did.
#[derive(Debug, Clone, PartialEq)]
pub struct CommandOutcome9 {
    pub command: RemoteCommand9,
    pub applied: bool,
    pub refusal: Option<Refusal9>,
    pub state_after: MPMusicPlaybackState,
    pub item_id_after: Option<u64>,
    pub position_after: f64,
    /// The round 8 skip outcome, for skip commands.
    pub skip_outcome: Option<SkipOutcome8>,
    /// The chapter index in effect after the command,
    /// when the current item has chapters.
    pub chapter_index_after: Option<usize>,
    pub like_state_after: Option<LikeState9>,
    pub rating_after: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SeekDirection9 {
    Forward,
    Backward,
}

#[derive(Debug, Clone, Copy)]
struct SeekState9 {
    direction: SeekDirection9,
    start_now: f64,
    start_position: f64,
    duration_secs: f64,
}

/// The round 9 remote router: the real command center
/// and now-playing info center, the now-playing clock,
/// feedback state, and the command log.
#[derive(Debug)]
pub struct RemoteRouter9 {
    center: MPRemoteCommandCenter,
    info: MPNowPlayingInfoCenter,
    clock: Option<NowPlayingClock8>,
    like_command: MPRemoteCommand,
    dislike_command: MPRemoteCommand,
    rating_command: MPRemoteCommand,
    bookmark_command: MPRemoteCommand,
    overrides: HashMap<RemoteCommand9, bool>,
    skip_forward_interval: f64,
    skip_backward_interval: f64,
    seek_rate: f64,
    seeking: Option<SeekState9>,
    chapters: HashMap<u64, Vec<Chapter8>>,
    like_states: HashMap<u64, LikeState9>,
    ratings: HashMap<u64, f64>,
    bookmarks: HashMap<u64, Vec<f64>>,
    log: Vec<CommandOutcome9>,
}

impl Default for RemoteRouter9 {
    fn default() -> Self {
        Self::new9()
    }
}

impl RemoteRouter9 {
    pub fn new9() -> Self {
        Self {
            center: MPRemoteCommandCenter::shared(),
            info: MPNowPlayingInfoCenter::default_center(),
            clock: None,
            like_command: MPRemoteCommand::new(),
            dislike_command: MPRemoteCommand::new(),
            rating_command: MPRemoteCommand::new(),
            bookmark_command: MPRemoteCommand::new(),
            overrides: HashMap::new(),
            skip_forward_interval: DEFAULT_SKIP_INTERVAL_SECS8,
            skip_backward_interval: DEFAULT_SKIP_INTERVAL_SECS8,
            seek_rate: DEFAULT_SEEK_RATE9,
            seeking: None,
            chapters: HashMap::new(),
            like_states: HashMap::new(),
            ratings: HashMap::new(),
            bookmarks: HashMap::new(),
            log: Vec::new(),
        }
    }

    pub fn center9(&self) -> &MPRemoteCommandCenter {
        &self.center
    }

    pub fn center_mut9(&mut self) -> &mut MPRemoteCommandCenter {
        &mut self.center
    }

    pub fn info9(&self) -> &MPNowPlayingInfoCenter {
        &self.info
    }

    pub fn clock9(&self) -> Option<&NowPlayingClock8> {
        self.clock.as_ref()
    }

    pub fn log9(&self) -> &[CommandOutcome9] {
        &self.log
    }

    pub fn applied_count9(&self) -> usize {
        self.log.iter().filter(|entry| entry.applied).count()
    }

    pub fn refused_count9(&self) -> usize {
        self.log.iter().filter(|entry| !entry.applied).count()
    }

    /// Invocations the real command center counted for
    /// one command (feedback commands count through
    /// their own `MPRemoteCommand`s).
    pub fn invocations9(&self, command: RemoteCommand9) -> u32 {
        match command {
            RemoteCommand9::Play => self.center.play.invocations(),
            RemoteCommand9::Pause => self.center.pause.invocations(),
            RemoteCommand9::TogglePlayPause => self.center.toggle_play_pause.invocations(),
            RemoteCommand9::NextTrack => self.center.next_track.invocations(),
            RemoteCommand9::PreviousTrack => self.center.previous_track.invocations(),
            RemoteCommand9::SkipForward => self.center.skip_forward.invocations(),
            RemoteCommand9::SkipBackward => self.center.skip_backward.invocations(),
            RemoteCommand9::SeekForward => self.center.seek_forward.invocations(),
            RemoteCommand9::SeekBackward => self.center.seek_backward.invocations(),
            RemoteCommand9::ChangePlaybackPosition => {
                self.center.change_playback_position.invocations()
            }
            RemoteCommand9::Like => self.like_command.invocations(),
            RemoteCommand9::Dislike => self.dislike_command.invocations(),
            RemoteCommand9::Rating => self.rating_command.invocations(),
            RemoteCommand9::Bookmark => self.bookmark_command.invocations(),
        }
    }

    /// Manually enable or disable one command on top of
    /// derived availability. A manual disable always
    /// wins; a manual enable cannot make an unavailable
    /// command available.
    pub fn set_command_enabled9(&mut self, command: RemoteCommand9, enabled: bool) {
        self.overrides.insert(command, enabled);
    }

    /// Set the skip intervals (seconds, clamped to
    /// finite non-negative values).
    pub fn set_skip_intervals9(&mut self, forward_secs: f64, backward_secs: f64) {
        let clean = |value: f64, fallback: f64| {
            if value.is_finite() {
                value.max(0.0)
            } else {
                fallback
            }
        };
        self.skip_forward_interval = clean(forward_secs, self.skip_forward_interval);
        self.skip_backward_interval = clean(backward_secs, self.skip_backward_interval);
    }

    pub fn skip_intervals9(&self) -> (f64, f64) {
        (self.skip_forward_interval, self.skip_backward_interval)
    }

    /// Set the press-and-release seek rate (playback
    /// seconds per caller-clock second, at least 1).
    pub fn set_seek_rate9(&mut self, rate: f64) {
        if rate.is_finite() {
            self.seek_rate = rate.max(1.0);
        }
    }

    pub fn seek_rate9(&self) -> f64 {
        self.seek_rate
    }

    /// Attach chapter markers to an item; skips and
    /// Previous use them through the clock.
    pub fn set_chapters9(&mut self, item_id: u64, chapters: Vec<Chapter8>) {
        self.chapters.insert(item_id, chapters);
    }

    pub fn chapters_for9(&self, item_id: u64) -> Vec<Chapter8> {
        self.chapters.get(&item_id).cloned().unwrap_or_default()
    }

    pub fn like_state9(&self, item_id: u64) -> LikeState9 {
        self.like_states.get(&item_id).copied().unwrap_or_default()
    }

    pub fn rating_for9(&self, item_id: u64) -> Option<f64> {
        self.ratings.get(&item_id).copied()
    }

    /// Bookmark positions for an item, ascending.
    pub fn bookmarks_for9(&self, item_id: u64) -> Vec<f64> {
        self.bookmarks.get(&item_id).cloned().unwrap_or_default()
    }

    pub fn is_seeking9(&self) -> bool {
        self.seeking.is_some()
    }

    /// The scrub position at `now` while a seek is
    /// held: the press position moved at the seek
    /// rate, clamped to the item.
    pub fn seek_position_at9(&self, now: f64) -> Option<f64> {
        let seek = self.seeking?;
        let elapsed = (now - seek.start_now).max(0.0);
        let moved = self.seek_rate * elapsed;
        let target = match seek.direction {
            SeekDirection9::Forward => seek.start_position + moved,
            SeekDirection9::Backward => seek.start_position - moved,
        };
        Some(target.clamp(0.0, seek.duration_secs))
    }

    fn effective9(&self, availability: CommandAvailability9, command: RemoteCommand9) -> bool {
        availability.is_enabled9(command) && self.overrides.get(&command).copied().unwrap_or(true)
    }

    /// Write derived availability (with overrides) into
    /// the command center's enabled flags and return
    /// the effective availability.
    pub fn refresh_availability9(
        &mut self,
        player: &MPMusicPlayerController,
    ) -> CommandAvailability9 {
        let derived = command_availability9(player);
        let mut effective = derived;
        macro_rules! apply {
            ($field:ident, $command:expr, $slot:expr) => {{
                let enabled = self.effective9(derived, $command);
                effective.$field = enabled;
                $slot.enabled = enabled;
            }};
        }
        apply!(play, RemoteCommand9::Play, self.center.play);
        apply!(pause, RemoteCommand9::Pause, self.center.pause);
        apply!(
            toggle_play_pause,
            RemoteCommand9::TogglePlayPause,
            self.center.toggle_play_pause
        );
        apply!(
            next_track,
            RemoteCommand9::NextTrack,
            self.center.next_track
        );
        apply!(
            previous_track,
            RemoteCommand9::PreviousTrack,
            self.center.previous_track
        );
        apply!(
            skip_forward,
            RemoteCommand9::SkipForward,
            self.center.skip_forward
        );
        apply!(
            skip_backward,
            RemoteCommand9::SkipBackward,
            self.center.skip_backward
        );
        apply!(
            seek_forward,
            RemoteCommand9::SeekForward,
            self.center.seek_forward
        );
        apply!(
            seek_backward,
            RemoteCommand9::SeekBackward,
            self.center.seek_backward
        );
        apply!(
            change_playback_position,
            RemoteCommand9::ChangePlaybackPosition,
            self.center.change_playback_position
        );
        apply!(like, RemoteCommand9::Like, self.like_command);
        apply!(dislike, RemoteCommand9::Dislike, self.dislike_command);
        apply!(rating, RemoteCommand9::Rating, self.rating_command);
        apply!(bookmark, RemoteCommand9::Bookmark, self.bookmark_command);
        effective
    }

    fn invoke9(&mut self, command: RemoteCommand9, value: Option<f64>) -> bool {
        match command {
            RemoteCommand9::Play => self.center.play.invoke(),
            RemoteCommand9::Pause => self.center.pause.invoke(),
            RemoteCommand9::TogglePlayPause => self.center.toggle_play_pause.invoke(),
            RemoteCommand9::NextTrack => self.center.next_track.invoke(),
            RemoteCommand9::PreviousTrack => self.center.previous_track.invoke(),
            RemoteCommand9::SkipForward => self.center.skip_forward.invoke(),
            RemoteCommand9::SkipBackward => self.center.skip_backward.invoke(),
            RemoteCommand9::SeekForward => self.center.seek_forward.invoke(),
            RemoteCommand9::SeekBackward => self.center.seek_backward.invoke(),
            RemoteCommand9::ChangePlaybackPosition => {
                self.center.change_playback_position.invoke_with_value(value)
            }
            RemoteCommand9::Like => self.like_command.invoke(),
            RemoteCommand9::Dislike => self.dislike_command.invoke(),
            RemoteCommand9::Rating => self.rating_command.invoke_with_value(value),
            RemoteCommand9::Bookmark => self.bookmark_command.invoke(),
        }
    }

    fn refusal_for9(&self, player: &MPMusicPlayerController) -> Refusal9 {
        if player.queue().is_empty() {
            Refusal9::NoQueue
        } else if player.now_playing_item().is_none() {
            Refusal9::NoCurrentItem
        } else {
            Refusal9::Disabled
        }
    }

    fn rebuild_clock9(&mut self, player: &MPMusicPlayerController, now: f64) {
        self.clock = NowPlayingClock8::from_player8(player, now).map(|clock| {
            let chapters = self.chapters_for9(clock.item_id);
            clock.with_chapters8(chapters)
        });
    }

    /// Publish now-playing info for the player's
    /// current state. Called after every applied
    /// command; also callable directly after the
    /// caller advances the player itself.
    pub fn sync_now_playing9(&mut self, player: &MPMusicPlayerController, now: f64) {
        self.rebuild_clock9(player, now);
        let Some(item) = player.now_playing_item().cloned() else {
            self.info.clear();
            return;
        };
        let elapsed = match self.seek_position_at9(now) {
            Some(scrub) => scrub,
            None => self
                .clock
                .as_ref()
                .map(|clock| clock.elapsed_at8(now))
                .unwrap_or_else(|| player.current_playback_time()),
        };
        let rate = match self.seeking {
            Some(seek) => match seek.direction {
                SeekDirection9::Forward => self.seek_rate,
                SeekDirection9::Backward => -self.seek_rate,
            },
            None => match player.playback_state() {
                MPMusicPlaybackState::Playing
                | MPMusicPlaybackState::SeekingForward
                | MPMusicPlaybackState::SeekingBackward => 1.0,
                _ => 0.0,
            },
        };
        let like_text = match self.like_state9(item.id) {
            LikeState9::None => "none",
            LikeState9::Liked => "liked",
            LikeState9::Disliked => "disliked",
        };
        let mut entries: Vec<(String, NowPlayingValue)> = vec![
            (
                "MPMediaItemPropertyTitle".to_string(),
                NowPlayingValue::Text(item.title.clone()),
            ),
            (
                "MPMediaItemPropertyArtist".to_string(),
                NowPlayingValue::Text(item.artist.clone()),
            ),
            (
                "MPMediaItemPropertyAlbumTitle".to_string(),
                NowPlayingValue::Text(item.album_title.clone()),
            ),
            (
                "MPMediaItemPropertyPlaybackDuration".to_string(),
                NowPlayingValue::Number(item.duration_secs),
            ),
            (
                "MPNowPlayingInfoPropertyElapsedPlaybackTime".to_string(),
                NowPlayingValue::Number(elapsed),
            ),
            (
                "MPNowPlayingInfoPropertyPlaybackRate".to_string(),
                NowPlayingValue::Number(rate),
            ),
            (
                "IOSRuntimeNowPlayingLikeState".to_string(),
                NowPlayingValue::Text(like_text.to_string()),
            ),
            (
                "IOSRuntimeNowPlayingBookmarkCount".to_string(),
                NowPlayingValue::Number(self.bookmarks_for9(item.id).len() as f64),
            ),
        ];
        if let Some(rating) = self.rating_for9(item.id) {
            entries.push((
                "IOSRuntimeNowPlayingRating".to_string(),
                NowPlayingValue::Number(rating),
            ));
        }
        self.info.set_now_playing_info(entries);
    }

    fn record9(
        &mut self,
        command: RemoteCommand9,
        applied: bool,
        refusal: Option<Refusal9>,
        player: &MPMusicPlayerController,
        now: f64,
        skip_outcome: Option<SkipOutcome8>,
        like_state_after: Option<LikeState9>,
        rating_after: Option<f64>,
    ) -> CommandOutcome9 {
        let outcome = CommandOutcome9 {
            command,
            applied,
            refusal,
            state_after: player.playback_state(),
            item_id_after: player.now_playing_item().map(|item| item.id),
            position_after: player.current_playback_time(),
            skip_outcome,
            chapter_index_after: self
                .clock
                .as_ref()
                .and_then(|clock| clock.chapter_index_at8(now)),
            like_state_after,
            rating_after,
        };
        self.log.push(outcome.clone());
        outcome
    }

    fn refused9(
        &mut self,
        command: RemoteCommand9,
        player: &MPMusicPlayerController,
        now: f64,
        refusal: Refusal9,
    ) -> CommandOutcome9 {
        self.record9(command, false, Some(refusal), player, now, None, None, None)
    }

    fn applied9(
        &mut self,
        command: RemoteCommand9,
        player: &MPMusicPlayerController,
        now: f64,
        skip_outcome: Option<SkipOutcome8>,
        like_state_after: Option<LikeState9>,
        rating_after: Option<f64>,
    ) -> CommandOutcome9 {
        self.sync_now_playing9(player, now);
        self.record9(
            command,
            true,
            None,
            player,
            now,
            skip_outcome,
            like_state_after,
            rating_after,
        )
    }

    /// Gate one command through availability and the
    /// command center. `Ok(())` means the center
    /// invoked it; the caller applies the player
    /// effect.
    fn gate9(
        &mut self,
        command: RemoteCommand9,
        player: &MPMusicPlayerController,
        value: Option<f64>,
    ) -> Result<(), Refusal9> {
        let availability = self.refresh_availability9(player);
        if !availability.is_enabled9(command) {
            return Err(self.refusal_for9(player));
        }
        if !self.invoke9(command, value) {
            return Err(Refusal9::Disabled);
        }
        Ok(())
    }

    pub fn play9(
        &mut self,
        player: &mut MPMusicPlayerController,
        now: f64,
    ) -> CommandOutcome9 {
        if let Err(refusal) = self.gate9(RemoteCommand9::Play, player, None) {
            return self.refused9(RemoteCommand9::Play, player, now, refusal);
        }
        match player.play() {
            Ok(()) => self.applied9(RemoteCommand9::Play, player, now, None, None, None),
            Err(_) => self.refused9(RemoteCommand9::Play, player, now, Refusal9::NoQueue),
        }
    }

    pub fn pause9(
        &mut self,
        player: &mut MPMusicPlayerController,
        now: f64,
    ) -> CommandOutcome9 {
        if let Err(refusal) = self.gate9(RemoteCommand9::Pause, player, None) {
            return self.refused9(RemoteCommand9::Pause, player, now, refusal);
        }
        player.pause();
        self.applied9(RemoteCommand9::Pause, player, now, None, None, None)
    }

    pub fn toggle_play_pause9(
        &mut self,
        player: &mut MPMusicPlayerController,
        now: f64,
    ) -> CommandOutcome9 {
        if let Err(refusal) = self.gate9(RemoteCommand9::TogglePlayPause, player, None) {
            return self.refused9(RemoteCommand9::TogglePlayPause, player, now, refusal);
        }
        if player.playback_state() == MPMusicPlaybackState::Playing {
            player.pause();
        } else if player.play().is_err() {
            return self.refused9(
                RemoteCommand9::TogglePlayPause,
                player,
                now,
                Refusal9::NoQueue,
            );
        }
        self.applied9(
            RemoteCommand9::TogglePlayPause,
            player,
            now,
            None,
            None,
            None,
        )
    }

    pub fn next_track9(
        &mut self,
        player: &mut MPMusicPlayerController,
        now: f64,
    ) -> CommandOutcome9 {
        if let Err(refusal) = self.gate9(RemoteCommand9::NextTrack, player, None) {
            return self.refused9(RemoteCommand9::NextTrack, player, now, refusal);
        }
        match player.skip_to_next_item() {
            Ok(()) => self.applied9(RemoteCommand9::NextTrack, player, now, None, None, None),
            Err(_) => self.refused9(RemoteCommand9::NextTrack, player, now, Refusal9::NoQueue),
        }
    }

    /// Previous with the restart rule: more than three
    /// seconds into the item (or chapter) restarts it,
    /// otherwise steps to the previous item. Chapter
    /// targets come from the clock.
    pub fn previous_track9(
        &mut self,
        player: &mut MPMusicPlayerController,
        now: f64,
    ) -> CommandOutcome9 {
        if let Err(refusal) = self.gate9(RemoteCommand9::PreviousTrack, player, None) {
            return self.refused9(RemoteCommand9::PreviousTrack, player, now, refusal);
        }
        self.rebuild_clock9(player, now);
        let position = player.current_playback_time();
        let index = current_index9(player).unwrap_or(0);
        let has_previous_item = index > 0;
        let chapters = self
            .clock
            .as_ref()
            .map(|clock| clock.chapters8().len())
            .unwrap_or(0);
        if chapters > 0 {
            let target = self
                .clock
                .as_ref()
                .map(|clock| clock.previous_chapter_start8(now))
                .unwrap_or(0.0);
            if target <= EPSILON9 && position <= PREVIOUS_RESTART_THRESHOLD_SECS9 && has_previous_item
            {
                let _ = player.skip_to_previous_item();
            } else {
                let _ = player.seek_to_time(target);
            }
        } else if position > PREVIOUS_RESTART_THRESHOLD_SECS9 || !has_previous_item {
            let _ = player.seek_to_time(0.0);
        } else {
            let _ = player.skip_to_previous_item();
        }
        self.applied9(
            RemoteCommand9::PreviousTrack,
            player,
            now,
            None,
            None,
            None,
        )
    }

    pub fn skip_forward9(
        &mut self,
        player: &mut MPMusicPlayerController,
        now: f64,
    ) -> CommandOutcome9 {
        if let Err(refusal) = self.gate9(RemoteCommand9::SkipForward, player, None) {
            return self.refused9(RemoteCommand9::SkipForward, player, now, refusal);
        }
        self.rebuild_clock9(player, now);
        let interval = self.skip_forward_interval;
        let outcome = self
            .clock
            .as_mut()
            .map(|clock| clock.skip_forward8(now, interval))
            .unwrap_or(SkipOutcome8::NextItem);
        match outcome {
            SkipOutcome8::Landed(target) => {
                let _ = player.seek_to_time(target);
            }
            SkipOutcome8::NextItem => {
                if has_next9(player) {
                    let _ = player.skip_to_next_item();
                } else if let Some(item) = player.now_playing_item().cloned() {
                    // No next item: park at the end
                    // instead of stopping playback.
                    let _ = player.seek_to_time(item.duration_secs);
                }
            }
            SkipOutcome8::PreviousItem => {}
        }
        self.applied9(
            RemoteCommand9::SkipForward,
            player,
            now,
            Some(outcome),
            None,
            None,
        )
    }

    pub fn skip_backward9(
        &mut self,
        player: &mut MPMusicPlayerController,
        now: f64,
    ) -> CommandOutcome9 {
        if let Err(refusal) = self.gate9(RemoteCommand9::SkipBackward, player, None) {
            return self.refused9(RemoteCommand9::SkipBackward, player, now, refusal);
        }
        self.rebuild_clock9(player, now);
        let interval = self.skip_backward_interval;
        let outcome = self
            .clock
            .as_mut()
            .map(|clock| clock.skip_backward8(now, interval))
            .unwrap_or(SkipOutcome8::PreviousItem);
        match outcome {
            SkipOutcome8::Landed(target) => {
                let _ = player.seek_to_time(target);
            }
            SkipOutcome8::PreviousItem => {
                if current_index9(player).map_or(false, |index| index > 0) {
                    let _ = player.skip_to_previous_item();
                } else {
                    let _ = player.seek_to_time(0.0);
                }
            }
            SkipOutcome8::NextItem => {}
        }
        self.applied9(
            RemoteCommand9::SkipBackward,
            player,
            now,
            Some(outcome),
            None,
            None,
        )
    }

    /// Change the playback position, clamped to the
    /// current item. The clamped value is what the
    /// command center records.
    pub fn change_position9(
        &mut self,
        player: &mut MPMusicPlayerController,
        now: f64,
        position_secs: f64,
    ) -> CommandOutcome9 {
        if !position_secs.is_finite() {
            return self.refused9(
                RemoteCommand9::ChangePlaybackPosition,
                player,
                now,
                Refusal9::InvalidValue,
            );
        }
        let duration = player
            .now_playing_item()
            .map(|item| item.duration_secs)
            .unwrap_or(0.0);
        let clamped = position_secs.clamp(0.0, duration.max(0.0));
        if let Err(refusal) = self.gate9(
            RemoteCommand9::ChangePlaybackPosition,
            player,
            Some(clamped),
        ) {
            return self.refused9(
                RemoteCommand9::ChangePlaybackPosition,
                player,
                now,
                refusal,
            );
        }
        let _ = player.seek_to_time(clamped);
        self.applied9(
            RemoteCommand9::ChangePlaybackPosition,
            player,
            now,
            None,
            None,
            None,
        )
    }

    fn begin_seek9(
        &mut self,
        command: RemoteCommand9,
        direction: SeekDirection9,
        player: &mut MPMusicPlayerController,
        now: f64,
    ) -> CommandOutcome9 {
        if let Err(refusal) = self.gate9(command, player, None) {
            return self.refused9(command, player, now, refusal);
        }
        let duration = player
            .now_playing_item()
            .map(|item| item.duration_secs)
            .unwrap_or(0.0);
        self.seeking = Some(SeekState9 {
            direction,
            start_now: now,
            start_position: player.current_playback_time(),
            duration_secs: duration,
        });
        match direction {
            SeekDirection9::Forward => player.begin_seeking_forward(),
            SeekDirection9::Backward => player.begin_seeking_backward(),
        }
        self.applied9(command, player, now, None, None, None)
    }

    /// Press seek-forward: scrubbing starts at the
    /// seek rate from the current position.
    pub fn begin_seek_forward9(
        &mut self,
        player: &mut MPMusicPlayerController,
        now: f64,
    ) -> CommandOutcome9 {
        self.begin_seek9(
            RemoteCommand9::SeekForward,
            SeekDirection9::Forward,
            player,
            now,
        )
    }

    pub fn begin_seek_backward9(
        &mut self,
        player: &mut MPMusicPlayerController,
        now: f64,
    ) -> CommandOutcome9 {
        self.begin_seek9(
            RemoteCommand9::SeekBackward,
            SeekDirection9::Backward,
            player,
            now,
        )
    }

    /// Release a held seek: land at the scrub position
    /// and restore the playing state.
    pub fn end_seek9(
        &mut self,
        player: &mut MPMusicPlayerController,
        now: f64,
    ) -> CommandOutcome9 {
        let Some(seek) = self.seeking else {
            return self.refused9(
                RemoteCommand9::SeekForward,
                player,
                now,
                Refusal9::NotSeeking,
            );
        };
        let command = match seek.direction {
            SeekDirection9::Forward => RemoteCommand9::SeekForward,
            SeekDirection9::Backward => RemoteCommand9::SeekBackward,
        };
        let target = self.seek_position_at9(now).unwrap_or(seek.start_position);
        self.seeking = None;
        let _ = player.seek_to_time(target);
        player.end_seeking();
        self.applied9(command, player, now, None, None, None)
    }

    pub fn like9(
        &mut self,
        player: &mut MPMusicPlayerController,
        now: f64,
    ) -> CommandOutcome9 {
        if let Err(refusal) = self.gate9(RemoteCommand9::Like, player, None) {
            return self.refused9(RemoteCommand9::Like, player, now, refusal);
        }
        let item_id = player.now_playing_item().map(|item| item.id).unwrap_or(0);
        let next = match self.like_state9(item_id) {
            LikeState9::Liked => LikeState9::None,
            _ => LikeState9::Liked,
        };
        self.like_states.insert(item_id, next);
        self.applied9(RemoteCommand9::Like, player, now, None, Some(next), None)
    }

    pub fn dislike9(
        &mut self,
        player: &mut MPMusicPlayerController,
        now: f64,
    ) -> CommandOutcome9 {
        if let Err(refusal) = self.gate9(RemoteCommand9::Dislike, player, None) {
            return self.refused9(RemoteCommand9::Dislike, player, now, refusal);
        }
        let item_id = player.now_playing_item().map(|item| item.id).unwrap_or(0);
        let next = match self.like_state9(item_id) {
            LikeState9::Disliked => LikeState9::None,
            _ => LikeState9::Disliked,
        };
        self.like_states.insert(item_id, next);
        self.applied9(
            RemoteCommand9::Dislike,
            player,
            now,
            None,
            Some(next),
            None,
        )
    }

    /// Set the current item's rating, clamped to
    /// 0.0..=5.0. A non-finite rating is refused.
    pub fn set_rating9(
        &mut self,
        player: &mut MPMusicPlayerController,
        now: f64,
        rating: f64,
    ) -> CommandOutcome9 {
        if !rating.is_finite() {
            return self.refused9(
                RemoteCommand9::Rating,
                player,
                now,
                Refusal9::InvalidValue,
            );
        }
        let clamped = rating.clamp(0.0, 5.0);
        if let Err(refusal) = self.gate9(RemoteCommand9::Rating, player, Some(clamped)) {
            return self.refused9(RemoteCommand9::Rating, player, now, refusal);
        }
        let item_id = player.now_playing_item().map(|item| item.id).unwrap_or(0);
        self.ratings.insert(item_id, clamped);
        self.applied9(
            RemoteCommand9::Rating,
            player,
            now,
            None,
            None,
            Some(clamped),
        )
    }

    /// Bookmark the current position on the current
    /// item. Bookmarks stay sorted; a bookmark within
    /// half a second of an existing one is a duplicate
    /// and adds nothing.
    pub fn bookmark9(
        &mut self,
        player: &mut MPMusicPlayerController,
        now: f64,
    ) -> CommandOutcome9 {
        if let Err(refusal) = self.gate9(RemoteCommand9::Bookmark, player, None) {
            return self.refused9(RemoteCommand9::Bookmark, player, now, refusal);
        }
        let item_id = player.now_playing_item().map(|item| item.id).unwrap_or(0);
        let position = player.current_playback_time();
        let marks = self.bookmarks.entry(item_id).or_default();
        if !marks.iter().any(|mark| (mark - position).abs() < 0.5) {
            marks.push(position);
            marks.sort_by(|a, b| a.partial_cmp(b).unwrap());
        }
        self.applied9(RemoteCommand9::Bookmark, player, now, None, None, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MPMediaItem;

    fn player_with(durations: &[f64]) -> MPMusicPlayerController {
        let mut player = MPMusicPlayerController::application_music_player();
        player.set_queue(
            durations
                .iter()
                .enumerate()
                .map(|(i, d)| {
                    let mut item =
                        MPMediaItem::new(i as u64 + 1, &format!("Song {}", i + 1), "Artist", *d);
                    item.album_title = "Album".to_string();
                    item
                })
                .collect(),
        );
        player
    }

    #[test]
    fn availability_matrix_follows_queue_and_state() {
        // No queue: everything disabled.
        let empty = MPMusicPlayerController::application_music_player();
        let availability = command_availability9(&empty);
        assert_eq!(availability.enabled_count9(), 0);
        assert!(!availability.play && !availability.next_track && !availability.seek_forward);

        // Queue but nothing current: only Play/Toggle.
        let queued = player_with(&[100.0, 100.0]);
        let availability = command_availability9(&queued);
        assert!(availability.play && availability.toggle_play_pause);
        assert!(!availability.pause && !availability.next_track && !availability.like);
        assert_eq!(availability.enabled_count9(), 2);

        // Playing the first track at position 0.
        let mut player = player_with(&[100.0, 100.0, 100.0]);
        player.play().unwrap();
        let availability = command_availability9(&player);
        assert!(!availability.play && availability.pause && availability.toggle_play_pause);
        assert!(availability.next_track);
        assert!(!availability.previous_track);
        assert!(availability.skip_forward && availability.seek_forward);
        assert!(!availability.skip_backward && !availability.seek_backward);
        assert!(availability.change_playback_position && availability.like && availability.rating);

        // Mid-track: backward commands open up.
        player.seek_to_time(50.0).unwrap();
        let availability = command_availability9(&player);
        assert!(availability.previous_track && availability.skip_backward && availability.seek_backward);

        // Last track at the end: no Next, no forward.
        player.skip_to_next_item().unwrap();
        player.skip_to_next_item().unwrap();
        player.seek_to_time(100.0).unwrap();
        let availability = command_availability9(&player);
        assert!(!availability.next_track);
        assert!(!availability.skip_forward && !availability.seek_forward);
        assert!(availability.previous_track && availability.skip_backward);

        // Repeat-all restores Next on the last track.
        player.set_repeat_mode(MPMusicRepeatMode::All);
        assert!(command_availability9(&player).next_track);
    }

    #[test]
    fn routing_applies_transport_commands() {
        let mut player = player_with(&[100.0, 100.0]);
        let mut router = RemoteRouter9::new9();
        assert!(router.play9(&mut player, 0.0).applied);
        assert_eq!(player.playback_state(), MPMusicPlaybackState::Playing);
        assert!(router.pause9(&mut player, 1.0).applied);
        assert_eq!(player.playback_state(), MPMusicPlaybackState::Paused);
        assert!(router.toggle_play_pause9(&mut player, 2.0).applied);
        assert_eq!(player.playback_state(), MPMusicPlaybackState::Playing);

        // Previous past the restart threshold restarts.
        player.seek_to_time(50.0).unwrap();
        let outcome = router.previous_track9(&mut player, 3.0);
        assert!(outcome.applied);
        assert_eq!(outcome.item_id_after, Some(1));
        assert_eq!(player.current_playback_time(), 0.0);

        assert!(router.next_track9(&mut player, 4.0).applied);
        assert_eq!(player.now_playing_item().unwrap().id, 2);
        // Previous at position 0 steps back an item.
        assert!(router.previous_track9(&mut player, 5.0).applied);
        assert_eq!(player.now_playing_item().unwrap().id, 1);
        assert_eq!(router.applied_count9(), 6);
        assert_eq!(router.invocations9(RemoteCommand9::Play), 1);
        assert_eq!(router.invocations9(RemoteCommand9::NextTrack), 1);
    }

    #[test]
    fn skip_intervals_clamp_at_item_boundaries() {
        let mut player = player_with(&[180.0, 180.0]);
        let mut router = RemoteRouter9::new9();
        router.play9(&mut player, 0.0);
        player.seek_to_time(30.0).unwrap();
        let outcome = router.skip_forward9(&mut player, 0.0);
        assert_eq!(outcome.skip_outcome, Some(SkipOutcome8::Landed(45.0)));
        assert_eq!(player.current_playback_time(), 45.0);

        // Configurable intervals.
        router.set_skip_intervals9(30.0, 30.0);
        assert_eq!(router.skip_intervals9(), (30.0, 30.0));
        player.seek_to_time(170.0).unwrap();
        let outcome = router.skip_forward9(&mut player, 0.0);
        assert_eq!(outcome.skip_outcome, Some(SkipOutcome8::NextItem));
        assert_eq!(player.now_playing_item().unwrap().id, 2);
        assert_eq!(player.current_playback_time(), 0.0);

        // Skip back past the start goes to the previous
        // item.
        player.seek_to_time(10.0).unwrap();
        let outcome = router.skip_backward9(&mut player, 0.0);
        assert_eq!(outcome.skip_outcome, Some(SkipOutcome8::PreviousItem));
        assert_eq!(player.now_playing_item().unwrap().id, 1);

        // Skip forward at the last item's end parks at
        // the end, still playing the same item.
        router.next_track9(&mut player, 0.0);
        player.seek_to_time(175.0).unwrap();
        let outcome = router.skip_forward9(&mut player, 0.0);
        assert_eq!(outcome.skip_outcome, Some(SkipOutcome8::NextItem));
        assert_eq!(player.now_playing_item().unwrap().id, 2);
        assert_eq!(player.current_playback_time(), 180.0);
        assert_eq!(player.playback_state(), MPMusicPlaybackState::Playing);
    }

    #[test]
    fn skip_reports_chapter_boundaries() {
        let mut player = player_with(&[180.0]);
        let mut router = RemoteRouter9::new9();
        router.set_chapters9(
            1,
            vec![
                Chapter8::new8(0.0, "Intro"),
                Chapter8::new8(60.0, "Middle"),
                Chapter8::new8(120.0, "Finale"),
            ],
        );
        router.play9(&mut player, 0.0);
        player.seek_to_time(50.0).unwrap();
        let outcome = router.skip_forward9(&mut player, 0.0);
        assert_eq!(outcome.skip_outcome, Some(SkipOutcome8::Landed(65.0)));
        assert_eq!(outcome.chapter_index_after, Some(1));
        // Previous 30 s into Middle restarts Middle.
        player.seek_to_time(90.0).unwrap();
        let outcome = router.previous_track9(&mut player, 0.0);
        assert_eq!(outcome.position_after, 60.0);
        assert_eq!(outcome.chapter_index_after, Some(1));
        // Previous 2 s into Middle steps to Intro.
        player.seek_to_time(62.0).unwrap();
        let outcome = router.previous_track9(&mut player, 0.0);
        assert_eq!(outcome.position_after, 0.0);
        assert_eq!(outcome.chapter_index_after, Some(0));
    }

    #[test]
    fn position_seek_clamps_and_records_clamped_value() {
        let mut player = player_with(&[100.0]);
        let mut router = RemoteRouter9::new9();
        router.play9(&mut player, 0.0);
        let outcome = router.change_position9(&mut player, 0.0, 9999.0);
        assert!(outcome.applied);
        assert_eq!(player.current_playback_time(), 100.0);
        assert_eq!(
            router.center9().change_playback_position.last_value(),
            Some(100.0)
        );
        let outcome = router.change_position9(&mut player, 0.0, -5.0);
        assert!(outcome.applied);
        assert_eq!(player.current_playback_time(), 0.0);
        let outcome = router.change_position9(&mut player, 0.0, f64::NAN);
        assert!(!outcome.applied);
        assert_eq!(outcome.refusal, Some(Refusal9::InvalidValue));
        assert_eq!(player.current_playback_time(), 0.0);
        assert_eq!(router.invocations9(RemoteCommand9::ChangePlaybackPosition), 2);
    }

    #[test]
    fn disabled_commands_do_not_mutate_the_player() {
        // Empty queue: Play refused by the center, no
        // invocation counted, state untouched.
        let mut empty = MPMusicPlayerController::application_music_player();
        let mut router = RemoteRouter9::new9();
        let outcome = router.play9(&mut empty, 0.0);
        assert!(!outcome.applied);
        assert_eq!(outcome.refusal, Some(Refusal9::NoQueue));
        assert_eq!(empty.playback_state(), MPMusicPlaybackState::Stopped);
        assert_eq!(router.invocations9(RemoteCommand9::Play), 0);

        // Last track: Next refused, playback continues.
        let mut player = player_with(&[100.0]);
        router.play9(&mut player, 0.0);
        player.seek_to_time(40.0).unwrap();
        let outcome = router.next_track9(&mut player, 0.0);
        assert!(!outcome.applied);
        assert_eq!(outcome.refusal, Some(Refusal9::Disabled));
        assert_eq!(player.now_playing_item().unwrap().id, 1);
        assert_eq!(player.current_playback_time(), 40.0);
        assert_eq!(player.playback_state(), MPMusicPlaybackState::Playing);
        assert_eq!(router.invocations9(RemoteCommand9::NextTrack), 0);

        // Manual override disables an available command.
        let mut player = player_with(&[100.0, 100.0]);
        router.play9(&mut player, 0.0);
        router.set_command_enabled9(RemoteCommand9::NextTrack, false);
        let outcome = router.next_track9(&mut player, 0.0);
        assert!(!outcome.applied);
        assert_eq!(player.now_playing_item().unwrap().id, 1);
        router.set_command_enabled9(RemoteCommand9::NextTrack, true);
        assert!(router.next_track9(&mut player, 0.0).applied);
        assert_eq!(player.now_playing_item().unwrap().id, 2);
        assert_eq!(router.refused_count9(), 3);
    }

    #[test]
    fn press_and_release_seek_scrubs_at_the_seek_rate() {
        let mut player = player_with(&[180.0]);
        let mut router = RemoteRouter9::new9();
        assert_eq!(router.seek_rate9(), DEFAULT_SEEK_RATE9);
        router.play9(&mut player, 100.0);
        player.seek_to_time(10.0).unwrap();
        let outcome = router.begin_seek_forward9(&mut player, 100.0);
        assert!(outcome.applied);
        assert!(router.is_seeking9());
        assert_eq!(
            player.playback_state(),
            MPMusicPlaybackState::SeekingForward
        );
        // 10 caller seconds at 4x: 10 + 40 = 50.
        assert_eq!(router.seek_position_at9(110.0), Some(50.0));
        let outcome = router.end_seek9(&mut player, 110.0);
        assert!(outcome.applied);
        assert_eq!(player.current_playback_time(), 50.0);
        assert_eq!(player.playback_state(), MPMusicPlaybackState::Playing);
        assert!(!router.is_seeking9());

        // Backward scrub clamps at the start.
        router.begin_seek_backward9(&mut player, 110.0);
        let outcome = router.end_seek9(&mut player, 130.0);
        assert!(outcome.applied);
        assert_eq!(player.current_playback_time(), 0.0);

        // A release with no press is refused.
        let outcome = router.end_seek9(&mut player, 131.0);
        assert!(!outcome.applied);
        assert_eq!(outcome.refusal, Some(Refusal9::NotSeeking));
        assert_eq!(router.invocations9(RemoteCommand9::SeekForward), 1);
        assert_eq!(router.invocations9(RemoteCommand9::SeekBackward), 1);
    }

    #[test]
    fn like_rating_and_bookmark_state() {
        let mut player = player_with(&[100.0, 100.0]);
        let mut router = RemoteRouter9::new9();
        // Feedback needs a current item.
        let outcome = router.like9(&mut player, 0.0);
        assert!(!outcome.applied);
        assert_eq!(outcome.refusal, Some(Refusal9::NoCurrentItem));

        router.play9(&mut player, 0.0);
        let outcome = router.like9(&mut player, 0.0);
        assert_eq!(outcome.like_state_after, Some(LikeState9::Liked));
        assert_eq!(router.like_state9(1), LikeState9::Liked);
        // Like again toggles off; dislike replaces.
        assert_eq!(
            router.like9(&mut player, 0.0).like_state_after,
            Some(LikeState9::None)
        );
        assert_eq!(
            router.dislike9(&mut player, 0.0).like_state_after,
            Some(LikeState9::Disliked)
        );
        assert_eq!(
            router.like9(&mut player, 0.0).like_state_after,
            Some(LikeState9::Liked)
        );
        // State is per item.
        router.next_track9(&mut player, 0.0);
        assert_eq!(router.like_state9(2), LikeState9::None);
        assert_eq!(router.like_state9(1), LikeState9::Liked);

        // Ratings clamp to 0..=5 and refuse non-finite.
        let outcome = router.set_rating9(&mut player, 0.0, 7.0);
        assert_eq!(outcome.rating_after, Some(5.0));
        assert_eq!(router.rating_for9(2), Some(5.0));
        let outcome = router.set_rating9(&mut player, 0.0, f64::INFINITY);
        assert!(!outcome.applied);
        assert_eq!(outcome.refusal, Some(Refusal9::InvalidValue));
        assert_eq!(router.rating_for9(2), Some(5.0));
        assert_eq!(router.set_rating9(&mut player, 0.0, -1.0).rating_after, Some(0.0));

        // Bookmarks sort and dedupe within half a
        // second.
        player.seek_to_time(20.0).unwrap();
        router.bookmark9(&mut player, 0.0);
        player.seek_to_time(10.0).unwrap();
        router.bookmark9(&mut player, 0.0);
        player.seek_to_time(10.2).unwrap();
        router.bookmark9(&mut player, 0.0);
        assert_eq!(router.bookmarks_for9(2), vec![10.0, 20.0]);
        assert_eq!(router.invocations9(RemoteCommand9::Bookmark), 3);
        assert_eq!(router.invocations9(RemoteCommand9::Like), 3);
    }

    #[test]
    fn now_playing_syncs_after_applied_commands_only() {
        let mut player = player_with(&[100.0, 200.0]);
        let mut router = RemoteRouter9::new9();
        router.play9(&mut player, 0.0);
        assert_eq!(
            router.info9().value("MPMediaItemPropertyTitle"),
            Some(&NowPlayingValue::Text("Song 1".to_string()))
        );
        assert_eq!(router.info9().elapsed_playback_time(), Some(0.0));
        assert_eq!(router.info9().playback_rate(), Some(1.0));
        assert_eq!(
            router.info9().value("MPMediaItemPropertyPlaybackDuration"),
            Some(&NowPlayingValue::Number(100.0))
        );

        router.change_position9(&mut player, 0.0, 42.0);
        assert_eq!(router.info9().elapsed_playback_time(), Some(42.0));

        router.next_track9(&mut player, 0.0);
        assert_eq!(
            router.info9().value("MPMediaItemPropertyTitle"),
            Some(&NowPlayingValue::Text("Song 2".to_string()))
        );
        assert_eq!(router.info9().elapsed_playback_time(), Some(0.0));
        assert_eq!(
            router.info9().value("MPMediaItemPropertyPlaybackDuration"),
            Some(&NowPlayingValue::Number(200.0))
        );

        router.pause9(&mut player, 0.0);
        assert_eq!(router.info9().playback_rate(), Some(0.0));

        // A refused command leaves the info untouched.
        let before = router.info9().now_playing_info().clone();
        router.set_command_enabled9(RemoteCommand9::Play, false);
        let outcome = router.play9(&mut player, 0.0);
        assert!(!outcome.applied);
        assert_eq!(router.info9().now_playing_info(), &before);

        // Feedback state publishes too.
        router.set_command_enabled9(RemoteCommand9::Play, true);
        router.play9(&mut player, 0.0);
        router.like9(&mut player, 0.0);
        assert_eq!(
            router.info9().value("IOSRuntimeNowPlayingLikeState"),
            Some(&NowPlayingValue::Text("liked".to_string()))
        );
        router.set_rating9(&mut player, 0.0, 4.5);
        assert_eq!(
            router.info9().value("IOSRuntimeNowPlayingRating"),
            Some(&NowPlayingValue::Number(4.5))
        );
        router.bookmark9(&mut player, 0.0);
        assert_eq!(
            router.info9().value("IOSRuntimeNowPlayingBookmarkCount"),
            Some(&NowPlayingValue::Number(1.0))
        );
    }
}
