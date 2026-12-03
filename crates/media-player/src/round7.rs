//! Media Player round 7: queue planning with repeat and
//! shuffle ordering.
//!
//! `MPMusicPlayerController` keeps a queue, a repeat
//! mode, and a shuffle mode, but its shuffle is only a
//! flag on a linear queue. This round plans the actual
//! playback order the way the Music app does: a shuffle
//! bag where every queued entry plays once before any
//! repeats, a reshuffle on repeat-all that never opens
//! with the track that just finished, album shuffle that
//! keeps each album's tracks in album order, and a
//! history stack so Previous walks back through what
//! actually played. Repeat-one replays on automatic
//! advance but a manual skip still moves on, and
//! Previous restarts the current track when it has
//! played past three seconds.
//!
//! Entries carry their own ids because the same song can
//! be queued twice; planning works on entries, not on
//! media ids. Shuffling uses a seeded xorshift generator
//! so an order is reproducible in tests.
//!
//! `QueuePlan7::from_player7` reads a player's queue and
//! modes, and `apply_order7` writes the planned order
//! back: the queue becomes the planned sequence from the
//! current entry on, shuffle turns off (the order is now
//! baked in), and playback starts at the current entry.
//! Applying resets the playback position; the plan is
//! for queue changes, not for mid-track mode flips.

use crate::{
    MPMusicPlaybackState, MPMusicPlayerController, MPMusicRepeatMode, MPMusicShuffleMode,
};

/// One queued entry: a media item plus a per-entry id,
/// so duplicate songs stay distinct.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueEntry7 {
    pub entry_id: u64,
    pub media_id: u64,
    pub album_title: String,
    pub track_number: u32,
}

impl QueueEntry7 {
    pub fn new(entry_id: u64, media_id: u64, album_title: &str, track_number: u32) -> Self {
        Self {
            entry_id,
            media_id,
            album_title: album_title.to_string(),
            track_number,
        }
    }
}

/// What an advance did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdvanceOutcome7 {
    /// Moved to this entry.
    Played(u64),
    /// Repeat-one replayed the current entry.
    Replayed(u64),
    /// Nothing left to play.
    QueueEnded,
}

/// What Previous did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreviousOutcome7 {
    /// Restarted the current entry (played past the
    /// restart threshold, or no history).
    Restarted(u64),
    /// Stepped back to this entry from history.
    Played(u64),
    /// No current entry.
    Empty,
}

/// Playback seconds past which Previous restarts the
/// current track instead of stepping back.
pub const PREVIOUS_RESTART_THRESHOLD_SECS: f64 = 3.0;

/// xorshift64* — small, seeded, reproducible.
#[derive(Debug, Clone)]
struct Rng7(u64);

impl Rng7 {
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545F4914F6CDD1D)
    }

    fn below(&mut self, bound: usize) -> usize {
        (self.next_u64() % bound as u64) as usize
    }
}

/// A planned playback order over a queue.
#[derive(Debug, Clone)]
pub struct QueuePlan7 {
    entries: Vec<QueueEntry7>,
    /// Entry ids in planned order for the current cycle.
    order: Vec<u64>,
    /// Index into `order` of the current entry.
    cursor: usize,
    repeat: MPMusicRepeatMode,
    shuffle: MPMusicShuffleMode,
    /// Entry ids already played, most recent last.
    history: Vec<u64>,
    rng: Rng7,
    next_entry_id: u64,
}

impl QueuePlan7 {
    /// Plan over `entries`, starting at `start_entry`
    /// (the first entry when `None` or unknown). Shuffle
    /// keeps the start entry first, as the Music app
    /// does when you tap a song with shuffle on.
    pub fn new(
        entries: Vec<QueueEntry7>,
        start_entry: Option<u64>,
        repeat: MPMusicRepeatMode,
        shuffle: MPMusicShuffleMode,
        seed: u64,
    ) -> Self {
        let next_entry_id = entries.iter().map(|e| e.entry_id).max().unwrap_or(0) + 1;
        let mut plan = Self {
            entries,
            order: Vec::new(),
            cursor: 0,
            repeat,
            shuffle,
            history: Vec::new(),
            rng: Rng7(seed | 1),
            next_entry_id,
        };
        plan.order = plan.build_order(start_entry, None);
        plan.cursor = 0;
        plan
    }

    /// Plan from a player's queue and modes, starting at
    /// its now-playing item.
    pub fn from_player7(player: &MPMusicPlayerController, seed: u64) -> Self {
        let entries: Vec<QueueEntry7> = player
            .queue()
            .iter()
            .enumerate()
            .map(|(index, item)| {
                QueueEntry7::new(index as u64 + 1, item.id, &item.album_title, item.track_number)
            })
            .collect();
        let start = player.now_playing_item().and_then(|now| {
            player
                .queue()
                .iter()
                .position(|item| item.id == now.id)
                .map(|index| index as u64 + 1)
        });
        Self::new(
            entries,
            start,
            player.repeat_mode(),
            player.shuffle_mode(),
            seed,
        )
    }

    fn entry(&self, entry_id: u64) -> Option<&QueueEntry7> {
        self.entries.iter().find(|e| e.entry_id == entry_id)
    }

    fn shuffled_ids(&mut self, ids: &mut [u64]) {
        // Fisher-Yates.
        for i in (1..ids.len()).rev() {
            let j = self.rng.below(i + 1);
            ids.swap(i, j);
        }
    }

    /// Build one cycle's order. `avoid_first` keeps a
    /// reshuffle from opening with the just-finished
    /// entry when the queue has more than one entry.
    fn build_order(&mut self, start_entry: Option<u64>, avoid_first: Option<u64>) -> Vec<u64> {
        let mut ids: Vec<u64> = self.entries.iter().map(|e| e.entry_id).collect();
        match self.shuffle {
            MPMusicShuffleMode::Off => {
                if let Some(start) = start_entry {
                    if let Some(pos) = ids.iter().position(|id| *id == start) {
                        ids.rotate_left(pos);
                    }
                }
            }
            MPMusicShuffleMode::Songs => {
                self.shuffled_ids(&mut ids);
                if let Some(start) = start_entry {
                    if let Some(pos) = ids.iter().position(|id| *id == start) {
                        ids.swap(0, pos);
                    }
                }
            }
            MPMusicShuffleMode::Albums => {
                // Group by album in first-seen order, shuffle
                // the album order, keep tracks in album
                // order (track number, then queue order).
                let mut albums: Vec<(String, Vec<u64>)> = Vec::new();
                for entry in &self.entries {
                    match albums.iter_mut().find(|(title, _)| *title == entry.album_title) {
                        Some((_, group)) => group.push(entry.entry_id),
                        None => albums.push((entry.album_title.clone(), vec![entry.entry_id])),
                    }
                }
                for (_, group) in albums.iter_mut() {
                    let entries = &self.entries;
                    group.sort_by_key(|id| {
                        entries
                            .iter()
                            .find(|e| e.entry_id == *id)
                            .map(|e| e.track_number)
                            .unwrap_or(0)
                    });
                }
                let mut album_order: Vec<usize> = (0..albums.len()).collect();
                for i in (1..album_order.len()).rev() {
                    let j = self.rng.below(i + 1);
                    album_order.swap(i, j);
                }
                // The start entry's album leads, from the
                // start entry on, then its earlier tracks
                // wrap to the album's end... simpler and
                // closer to Music: the start album leads
                // whole, starting at its first track unless
                // the start entry is mid-album.
                if let Some(start) = start_entry {
                    if let Some(start_album) = self.entry(start).map(|e| e.album_title.clone()) {
                        if let Some(pos) = album_order
                            .iter()
                            .position(|&i| albums[i].0 == start_album)
                        {
                            album_order.swap(0, pos);
                        }
                    }
                }
                ids = album_order
                    .iter()
                    .flat_map(|&i| albums[i].1.iter().copied())
                    .collect();
                if let Some(start) = start_entry {
                    if let Some(pos) = ids.iter().position(|id| *id == start) {
                        // Rotate within the leading album so
                        // the start entry plays first and the
                        // album's earlier tracks follow it.
                        let album_len = albums[album_order[0]].1.len();
                        let mut lead: Vec<u64> = ids.drain(..album_len).collect();
                        lead.rotate_left(pos);
                        ids = lead.into_iter().chain(ids).collect();
                    }
                }
            }
        }
        if let Some(avoid) = avoid_first {
            if ids.len() > 1 && ids.first() == Some(&avoid) {
                // Swap the opener with a later entry.
                let swap_with = 1 + self.rng.below(ids.len() - 1);
                ids.swap(0, swap_with);
            }
        }
        ids
    }

    pub fn current7(&self) -> Option<&QueueEntry7> {
        self.order
            .get(self.cursor)
            .and_then(|id| self.entry(*id))
    }

    pub fn current_entry_id7(&self) -> Option<u64> {
        self.order.get(self.cursor).copied()
    }

    /// The full planned order for this cycle.
    pub fn order7(&self) -> &[u64] {
        &self.order
    }

    pub fn history7(&self) -> &[u64] {
        &self.history
    }

    pub fn repeat_mode7(&self) -> MPMusicRepeatMode {
        self.repeat
    }

    pub fn shuffle_mode7(&self) -> MPMusicShuffleMode {
        self.shuffle
    }

    pub fn set_repeat7(&mut self, repeat: MPMusicRepeatMode) {
        self.repeat = repeat;
    }

    /// Advance because the current track finished
    /// (`automatic`) or the user skipped. Repeat-one
    /// replays on automatic advance only.
    pub fn advance7(&mut self, automatic: bool) -> AdvanceOutcome7 {
        let Some(current) = self.current_entry_id7() else {
            return AdvanceOutcome7::QueueEnded;
        };
        if automatic && self.repeat == MPMusicRepeatMode::One {
            return AdvanceOutcome7::Replayed(current);
        }
        self.history.push(current);
        if self.cursor + 1 < self.order.len() {
            self.cursor += 1;
            return AdvanceOutcome7::Played(self.order[self.cursor]);
        }
        // End of the cycle.
        match self.repeat {
            MPMusicRepeatMode::All => {
                self.order = self.build_order(None, Some(current));
                self.cursor = 0;
                AdvanceOutcome7::Played(self.order[0])
            }
            _ => AdvanceOutcome7::QueueEnded,
        }
    }

    /// Step back: restart the current entry when it has
    /// played past the threshold, else pop history.
    pub fn previous7(&mut self, playback_time_secs: f64) -> PreviousOutcome7 {
        let Some(current) = self.current_entry_id7() else {
            return PreviousOutcome7::Empty;
        };
        if playback_time_secs > PREVIOUS_RESTART_THRESHOLD_SECS {
            return PreviousOutcome7::Restarted(current);
        }
        match self.history.pop() {
            Some(previous) => {
                if let Some(pos) = self.order.iter().position(|id| *id == previous) {
                    self.cursor = pos;
                }
                PreviousOutcome7::Played(previous)
            }
            None => PreviousOutcome7::Restarted(current),
        }
    }

    /// The next `count` entries that will play, crossing
    /// the reshuffle boundary when repeat-all is on.
    /// Previews do not consume the plan.
    pub fn upcoming7(&self, count: usize) -> Vec<u64> {
        let mut preview = self.clone();
        let mut result = Vec::new();
        while result.len() < count {
            match preview.advance7(false) {
                AdvanceOutcome7::Played(id) | AdvanceOutcome7::Replayed(id) => result.push(id),
                AdvanceOutcome7::QueueEnded => break,
            }
        }
        result
    }

    /// Queue a song to play next, right after the
    /// current entry. Returns the new entry id.
    pub fn insert_next7(
        &mut self,
        media_id: u64,
        album_title: &str,
        track_number: u32,
    ) -> u64 {
        let entry_id = self.next_entry_id;
        self.next_entry_id += 1;
        self.entries
            .push(QueueEntry7::new(entry_id, media_id, album_title, track_number));
        let at = if self.order.is_empty() {
            0
        } else {
            self.cursor + 1
        };
        self.order.insert(at, entry_id);
        entry_id
    }

    /// Remove an entry from the queue. Removing the
    /// current entry advances to the next one (or ends
    /// the queue). Returns the entry now current.
    pub fn remove7(&mut self, entry_id: u64) -> Option<u64> {
        let order_pos = self.order.iter().position(|id| *id == entry_id)?;
        let was_current = order_pos == self.cursor;
        self.order.remove(order_pos);
        self.entries.retain(|e| e.entry_id != entry_id);
        self.history.retain(|id| *id != entry_id);
        if self.order.is_empty() {
            self.cursor = 0;
            return None;
        }
        if order_pos < self.cursor {
            self.cursor -= 1;
        } else if was_current && self.cursor >= self.order.len() {
            // Removed the last entry while it was current.
            if self.repeat == MPMusicRepeatMode::All {
                let last = self.history.last().copied();
                self.order = self.build_order(None, last);
                self.cursor = 0;
            } else {
                self.cursor = self.order.len() - 1;
                return None;
            }
        }
        self.current_entry_id7()
    }

    /// Write the planned order into a player: its queue
    /// becomes the planned sequence from the current
    /// entry on, shuffle turns off (the order is baked
    /// in), repeat is preserved, and playback starts at
    /// the current entry. Resets playback position.
    pub fn apply_order7(&self, player: &mut MPMusicPlayerController) {
        let items: Vec<crate::MPMediaItem> = self
            .order
            .iter()
            .skip(self.cursor)
            .filter_map(|id| self.entry(*id))
            .map(|entry| {
                let mut item = crate::MPMediaItem::new(entry.media_id, "", "", 0.0);
                item.album_title = entry.album_title.clone();
                item.track_number = entry.track_number;
                item
            })
            .collect();
        player.set_queue(items);
        player.set_shuffle_mode(MPMusicShuffleMode::Off);
        player.set_repeat_mode(self.repeat);
        if !self.order.is_empty() {
            let _ = player.play();
        }
    }
}

/// Whether a player is mid-playback, for callers
/// deciding whether applying a plan would interrupt.
pub fn player_is_playing7(player: &MPMusicPlayerController) -> bool {
    player.playback_state() == MPMusicPlaybackState::Playing
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MPMediaItem;

    fn entries(count: u64) -> Vec<QueueEntry7> {
        (1..=count)
            .map(|id| QueueEntry7::new(id, id * 10, &format!("Album {}", id % 3), (id % 5) as u32 + 1))
            .collect()
    }

    #[test]
    fn shuffle_bag_plays_every_entry_once_per_cycle() {
        let mut plan = QueuePlan7::new(
            entries(8),
            Some(3),
            MPMusicRepeatMode::All,
            MPMusicShuffleMode::Songs,
            42,
        );
        assert_eq!(plan.current_entry_id7(), Some(3));
        let mut played = vec![3];
        for _ in 0..7 {
            match plan.advance7(true) {
                AdvanceOutcome7::Played(id) => played.push(id),
                other => panic!("unexpected {other:?}"),
            }
        }
        let mut sorted = played.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, vec![1, 2, 3, 4, 5, 6, 7, 8]);
        // Next cycle reshuffles without opening on the
        // track that just finished.
        let last = *played.last().unwrap();
        match plan.advance7(true) {
            AdvanceOutcome7::Played(id) => assert_ne!(id, last),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn repeat_one_replays_automatically_but_skip_moves() {
        let mut plan = QueuePlan7::new(
            entries(4),
            None,
            MPMusicRepeatMode::One,
            MPMusicShuffleMode::Off,
            7,
        );
        assert_eq!(plan.current_entry_id7(), Some(1));
        assert_eq!(plan.advance7(true), AdvanceOutcome7::Replayed(1));
        assert_eq!(plan.current_entry_id7(), Some(1));
        assert_eq!(plan.advance7(false), AdvanceOutcome7::Played(2));
        // Repeat-one at the end: automatic replays, skip
        // ends the queue.
        plan.advance7(false);
        plan.advance7(false);
        assert_eq!(plan.current_entry_id7(), Some(4));
        assert_eq!(plan.advance7(true), AdvanceOutcome7::Replayed(4));
        assert_eq!(plan.advance7(false), AdvanceOutcome7::QueueEnded);
    }

    #[test]
    fn previous_restarts_or_steps_back() {
        let mut plan = QueuePlan7::new(
            entries(4),
            None,
            MPMusicRepeatMode::Off,
            MPMusicShuffleMode::Off,
            7,
        );
        plan.advance7(false);
        plan.advance7(false);
        assert_eq!(plan.current_entry_id7(), Some(3));
        // Past three seconds: restart.
        assert_eq!(plan.previous7(10.0), PreviousOutcome7::Restarted(3));
        // Early: step back through history.
        assert_eq!(plan.previous7(1.0), PreviousOutcome7::Played(2));
        assert_eq!(plan.previous7(0.5), PreviousOutcome7::Played(1));
        // No history left: restart.
        assert_eq!(plan.previous7(0.0), PreviousOutcome7::Restarted(1));
    }

    #[test]
    fn album_shuffle_keeps_album_tracks_together() {
        let mut queue = Vec::new();
        let mut id = 0;
        for album in ["Alpha", "Beta", "Gamma"] {
            for track in 1..=3u32 {
                id += 1;
                queue.push(QueueEntry7::new(id, id * 10, album, track));
            }
        }
        let plan = QueuePlan7::new(
            queue,
            Some(5), // Beta track 2
            MPMusicRepeatMode::Off,
            MPMusicShuffleMode::Albums,
            99,
        );
        let order = plan.order7().to_vec();
        assert_eq!(order[0], 5);
        // Every album's entries are consecutive.
        for album_ids in [[1u64, 2, 3], [4, 5, 6], [7, 8, 9]] {
            let positions: Vec<usize> = album_ids
                .iter()
                .map(|id| order.iter().position(|x| x == id).unwrap())
                .collect();
            let min = *positions.iter().min().unwrap();
            let max = *positions.iter().max().unwrap();
            assert_eq!(max - min, 2, "album split in {order:?}");
        }
        // Within an album, tracks follow track order,
        // wrapping from the start entry.
        let beta: Vec<u64> = order
            .iter()
            .copied()
            .filter(|id| (4..=6).contains(id))
            .collect();
        assert_eq!(beta, vec![5, 6, 4]);
    }

    #[test]
    fn upcoming_preview_crosses_the_reshuffle() {
        let plan = QueuePlan7::new(
            entries(3),
            None,
            MPMusicRepeatMode::All,
            MPMusicShuffleMode::Songs,
            5,
        );
        let upcoming = plan.upcoming7(7);
        assert_eq!(upcoming.len(), 7);
        // First cycle covers every entry once.
        let mut first_cycle = upcoming[..2].to_vec();
        first_cycle.push(plan.current_entry_id7().unwrap());
        first_cycle.sort_unstable();
        assert_eq!(first_cycle, vec![1, 2, 3]);
        // The preview did not move the plan.
        assert_eq!(plan.current_entry_id7(), Some(plan.order7()[0]));
        assert!(plan.history7().is_empty());
    }

    #[test]
    fn insert_next_and_remove_current() {
        let mut plan = QueuePlan7::new(
            entries(3),
            None,
            MPMusicRepeatMode::Off,
            MPMusicShuffleMode::Off,
            1,
        );
        let inserted = plan.insert_next7(999, "Album 9", 1);
        assert_eq!(plan.advance7(false), AdvanceOutcome7::Played(inserted));
        // Removing the current entry lands on the next.
        assert_eq!(plan.remove7(inserted), Some(2));
        assert_eq!(plan.current_entry_id7(), Some(2));
        // Removing an upcoming entry keeps the current.
        assert_eq!(plan.remove7(3), Some(2));
        assert_eq!(plan.advance7(false), AdvanceOutcome7::QueueEnded);
        // Removing everything empties the plan.
        assert_eq!(plan.remove7(1), Some(2));
        assert_eq!(plan.remove7(2), None);
        assert_eq!(plan.current_entry_id7(), None);
        assert_eq!(plan.previous7(0.0), PreviousOutcome7::Empty);
    }

    #[test]
    fn plan_applies_to_a_player() {
        let mut player = MPMusicPlayerController::application_music_player();
        let items: Vec<MPMediaItem> = (1..=4u64)
            .map(|id| {
                let mut item = MPMediaItem::new(id, &format!("Song {id}"), "Artist", 180.0);
                item.album_title = "Album".to_string();
                item.track_number = id as u32;
                item
            })
            .collect();
        player.set_queue(items);
        player.set_shuffle_mode(MPMusicShuffleMode::Songs);
        player.set_repeat_mode(MPMusicRepeatMode::All);
        player.play().unwrap();
        assert!(player_is_playing7(&player));

        let plan = QueuePlan7::from_player7(&player, 1234);
        plan.apply_order7(&mut player);
        assert_eq!(player.shuffle_mode(), MPMusicShuffleMode::Off);
        assert_eq!(player.repeat_mode(), MPMusicRepeatMode::All);
        let queue_ids: Vec<u64> = player.queue().iter().map(|item| item.id).collect();
        let planned_media: Vec<u64> = plan
            .order7()
            .iter()
            .map(|entry| entry * 10 / 10) // entry ids 1..=4 map to media ids 1..=4 here
            .collect();
        assert_eq!(queue_ids, planned_media);
        assert!(player_is_playing7(&player));
    }

    #[test]
    fn duplicate_songs_stay_distinct_entries() {
        let queue = vec![
            QueueEntry7::new(1, 42, "A", 1),
            QueueEntry7::new(2, 42, "A", 1),
            QueueEntry7::new(3, 43, "A", 2),
        ];
        let mut plan = QueuePlan7::new(
            queue,
            None,
            MPMusicRepeatMode::Off,
            MPMusicShuffleMode::Off,
            3,
        );
        assert_eq!(plan.current7().unwrap().media_id, 42);
        assert_eq!(plan.advance7(false), AdvanceOutcome7::Played(2));
        assert_eq!(plan.current7().unwrap().media_id, 42);
        assert_eq!(plan.advance7(false), AdvanceOutcome7::Played(3));
    }
}
