//! Media round 11: queue ordering depth —
//! artist-separated shuffle, queue mutation semantics,
//! and the end-of-queue behavior matrix.
//!
//! Round 7 plans a playback order with a shuffle bag.
//! This round covers what happens when the queue
//! changes under a playing track and when shuffle has
//! to sound shuffled. `artist_separated_order11`
//! orders tracks so no two consecutive entries share
//! an artist whenever the catalog allows it, counting
//! the adjacencies a dominant artist makes unavoidable.
//! `QueueOrder11` mutates a live queue: play-next
//! insertion that does not reshuffle the bag, removal
//! of the current entry advancing playback, queue
//! replacement that keeps the now-playing entry when
//! it survives, and shuffle toggling that only
//! reorders the upcoming tail. The end of the queue is
//! a matrix over repeat mode and advance kind: repeat
//! one replays only on automatic advance, repeat all
//! wraps (reshuffling under shuffle, avoiding the
//! just-finished opener), and repeat off stops — after
//! which the next advance restarts the queue.

use crate::{MPMusicRepeatMode, MPMusicShuffleMode};

/// One queue entry with its artist, so shuffle can
/// separate same-artist tracks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueEntry11 {
    pub entry_id: u64,
    pub media_id: u64,
    pub artist: String,
    pub album_title: String,
    pub track_number: u32,
}

impl QueueEntry11 {
    pub fn new11(entry_id: u64, media_id: u64, artist: &str) -> Self {
        Self {
            entry_id,
            media_id,
            artist: artist.to_string(),
            album_title: String::new(),
            track_number: 0,
        }
    }
}

/// xorshift64* — small, seeded, reproducible.
#[derive(Debug, Clone)]
struct Rng11(u64);

impl Rng11 {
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

/// Order entries so consecutive tracks avoid sharing
/// an artist. Greedy: at each step take a track from
/// the artist with the most tracks remaining (seeded
/// tie-break), never the previous artist while another
/// artist still has tracks. `first` pins one entry at
/// the head (the tapped song). Returns the order and
/// the number of same-artist adjacencies that were
/// unavoidable.
pub fn artist_separated_order11(
    entries: &[QueueEntry11],
    first: Option<u64>,
    seed: u64,
) -> (Vec<u64>, usize) {
    let mut rng = Rng11(seed | 1);
    let mut remaining: Vec<&QueueEntry11> = entries.iter().collect();
    let mut order: Vec<u64> = Vec::with_capacity(entries.len());
    let mut unavoidable = 0usize;
    let mut last_artist: Option<String> = None;

    if let Some(first_id) = first {
        if let Some(pos) = remaining.iter().position(|e| e.entry_id == first_id) {
            let entry = remaining.remove(pos);
            order.push(entry.entry_id);
            last_artist = Some(entry.artist.clone());
        }
    }
    while !remaining.is_empty() {
        // Count remaining per artist.
        let mut counts: Vec<(&str, usize)> = Vec::new();
        for entry in &remaining {
            match counts.iter_mut().find(|(a, _)| *a == entry.artist.as_str()) {
                Some((_, n)) => *n += 1,
                None => counts.push((entry.artist.as_str(), 1)),
            }
        }
        // Prefer the most-remaining artist that is not
        // the previous one; only when nothing else
        // remains is an adjacency unavoidable.
        let fresh_max = counts
            .iter()
            .filter(|(artist, _)| Some(*artist) != last_artist.as_deref())
            .map(|(_, n)| *n)
            .max();
        let candidates: Vec<&str> = match fresh_max {
            Some(max_count) => counts
                .iter()
                .filter(|(artist, n)| {
                    *n == max_count && Some(*artist) != last_artist.as_deref()
                })
                .map(|(artist, _)| *artist)
                .collect(),
            None => {
                unavoidable += 1;
                counts.iter().map(|(artist, _)| *artist).collect()
            }
        };
        let artist = candidates[rng.below(candidates.len())];
        let positions: Vec<usize> = remaining
            .iter()
            .enumerate()
            .filter(|(_, e)| e.artist == artist)
            .map(|(i, _)| i)
            .collect();
        let pick = positions[rng.below(positions.len())];
        let entry = remaining.remove(pick);
        order.push(entry.entry_id);
        last_artist = Some(entry.artist.clone());
    }
    (order, unavoidable)
}

/// What an advance did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdvanceOutcome11 {
    /// Moved to this entry.
    Played(u64),
    /// Repeat-one replayed the current entry.
    Replayed(u64),
    /// Repeat-all wrapped to this entry.
    Wrapped(u64),
    /// The queue ended (repeat off). The next advance
    /// restarts from the first entry.
    Stopped,
    /// No queue to advance.
    Empty,
}

/// What Previous did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviousOutcome11 {
    Restarted(u64),
    Played(u64),
    Empty,
}

/// What removing an entry did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoveOutcome11 {
    /// An upcoming or played entry went away; playback
    /// continues on the current entry.
    Removed,
    /// The current entry was removed; playback moved
    /// to this entry.
    RemovedCurrent { now_playing: u64 },
    /// The current entry was removed and nothing
    /// follows it.
    RemovedCurrentStopped,
    NotFound,
}

/// What replacing the queue did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplaceOutcome11 {
    /// The now-playing entry survives in the new
    /// queue and keeps playing.
    KeptCurrent(u64),
    /// The now-playing entry is gone; playback moved
    /// to this entry (the new queue's first playable).
    CurrentDropped { now_playing: u64 },
    /// The new queue is empty.
    Emptied,
}

/// Playback seconds past which Previous restarts the
/// current track.
pub const PREVIOUS_RESTART_THRESHOLD_SECS11: f64 = 3.0;

/// A live playback queue with mutation semantics.
#[derive(Debug, Clone)]
pub struct QueueOrder11 {
    entries: Vec<QueueEntry11>,
    /// Entry ids in the order the queue was given.
    original_order: Vec<u64>,
    /// Entry ids in play order.
    order: Vec<u64>,
    cursor: usize,
    repeat: MPMusicRepeatMode,
    shuffle: MPMusicShuffleMode,
    /// Entry ids already played, most recent last.
    history: Vec<u64>,
    stopped: bool,
    rng: Rng11,
    next_entry_id: u64,
}

impl QueueOrder11 {
    /// Build a queue starting at `start_entry` (the
    /// first entry when `None` or unknown). Under
    /// shuffle the start entry plays first and the rest
    /// is artist-separated.
    pub fn new11(
        entries: Vec<QueueEntry11>,
        start_entry: Option<u64>,
        repeat: MPMusicRepeatMode,
        shuffle: MPMusicShuffleMode,
        seed: u64,
    ) -> Self {
        let next_entry_id = entries.iter().map(|e| e.entry_id).max().unwrap_or(0) + 1;
        let original_order: Vec<u64> = entries.iter().map(|e| e.entry_id).collect();
        let start = start_entry
            .filter(|id| original_order.contains(id))
            .or_else(|| original_order.first().copied());
        let (order, cursor) = match (shuffle, start) {
            (MPMusicShuffleMode::Off, Some(start_id)) => {
                let cursor = original_order.iter().position(|id| *id == start_id).unwrap();
                (original_order.clone(), cursor)
            }
            (_, Some(start_id)) => {
                let (order, _) = artist_separated_order11(&entries, Some(start_id), seed);
                (order, 0)
            }
            (_, None) => (Vec::new(), 0),
        };
        Self {
            entries,
            original_order,
            order,
            cursor,
            repeat,
            shuffle,
            history: Vec::new(),
            stopped: false,
            rng: Rng11(seed | 1),
            next_entry_id,
        }
    }

    pub fn now_playing11(&self) -> Option<u64> {
        if self.stopped {
            return None;
        }
        self.order.get(self.cursor).copied()
    }

    pub fn order11(&self) -> &[u64] {
        &self.order
    }

    pub fn history11(&self) -> &[u64] {
        &self.history
    }

    pub fn is_stopped11(&self) -> bool {
        self.stopped
    }

    fn entry11(&self, entry_id: u64) -> Option<&QueueEntry11> {
        self.entries.iter().find(|e| e.entry_id == entry_id)
    }

    /// Advance playback. `automatic` is true when the
    /// current track finished on its own (repeat-one
    /// applies); a manual next skips repeat-one.
    pub fn advance11(&mut self, automatic: bool) -> AdvanceOutcome11 {
        if self.order.is_empty() {
            return AdvanceOutcome11::Empty;
        }
        if self.stopped {
            // Restart the queue from the top.
            self.stopped = false;
            self.cursor = 0;
            self.history.clear();
            return AdvanceOutcome11::Played(self.order[0]);
        }
        let current = self.order[self.cursor];
        if automatic && self.repeat == MPMusicRepeatMode::One {
            return AdvanceOutcome11::Replayed(current);
        }
        if self.cursor + 1 < self.order.len() {
            self.history.push(current);
            self.cursor += 1;
            return AdvanceOutcome11::Played(self.order[self.cursor]);
        }
        // End of the order.
        match self.repeat {
            MPMusicRepeatMode::All => {
                self.history.push(current);
                if self.shuffle != MPMusicShuffleMode::Off && self.order.len() > 1 {
                    let seed = self.rng.next_u64();
                    let (mut order, _) =
                        artist_separated_order11(&self.entries, None, seed);
                    // Avoid opening the new cycle with the
                    // track that just finished.
                    if order[0] == current {
                        order.swap(0, 1);
                    }
                    self.order = order;
                }
                self.cursor = 0;
                AdvanceOutcome11::Wrapped(self.order[0])
            }
            _ => {
                self.stopped = true;
                AdvanceOutcome11::Stopped
            }
        }
    }

    /// Step back: restart the current track when it has
    /// played past the threshold, else play the
    /// previous entry from history.
    pub fn previous11(&mut self, elapsed_secs: f64) -> PreviousOutcome11 {
        let Some(current) = self.now_playing11() else {
            return PreviousOutcome11::Empty;
        };
        if elapsed_secs > PREVIOUS_RESTART_THRESHOLD_SECS11 {
            return PreviousOutcome11::Restarted(current);
        }
        match self.history.pop() {
            Some(previous) => {
                if let Some(pos) = self.order.iter().position(|id| *id == previous) {
                    self.cursor = pos;
                }
                PreviousOutcome11::Played(previous)
            }
            None => PreviousOutcome11::Restarted(current),
        }
    }

    /// Queue `entry` to play next. An entry already in
    /// the queue is moved; a new entry is inserted.
    /// The rest of the order is untouched.
    pub fn play_next11(&mut self, entry: QueueEntry11) -> u64 {
        let entry_id = entry.entry_id;
        if self.entry11(entry_id).is_none() {
            self.entries.push(entry);
            self.original_order.push(entry_id);
            if entry_id >= self.next_entry_id {
                self.next_entry_id = entry_id + 1;
            }
        }
        if let Some(pos) = self.order.iter().position(|id| *id == entry_id) {
            if pos == self.cursor && !self.stopped {
                return entry_id; // already playing
            }
            self.order.remove(pos);
            if pos < self.cursor {
                self.cursor -= 1;
            }
        }
        let insert_at = if self.order.is_empty() {
            0
        } else {
            self.cursor + 1
        };
        self.order.insert(insert_at.min(self.order.len()), entry_id);
        entry_id
    }

    /// Append an entry to the end of the play order.
    pub fn append11(&mut self, mut entry: QueueEntry11) -> u64 {
        if entry.entry_id == 0 {
            entry.entry_id = self.next_entry_id;
        }
        let entry_id = entry.entry_id;
        if self.entry11(entry_id).is_none() {
            self.entries.push(entry);
            self.original_order.push(entry_id);
            self.order.push(entry_id);
            if entry_id >= self.next_entry_id {
                self.next_entry_id = entry_id + 1;
            }
        }
        entry_id
    }

    /// Remove an entry. Removing the current entry
    /// advances to whatever follows it in the order
    /// (wrapping under repeat-all).
    pub fn remove11(&mut self, entry_id: u64) -> RemoveOutcome11 {
        let Some(pos) = self.order.iter().position(|id| *id == entry_id) else {
            return RemoveOutcome11::NotFound;
        };
        let was_current = pos == self.cursor && !self.stopped;
        self.order.remove(pos);
        self.entries.retain(|e| e.entry_id != entry_id);
        self.original_order.retain(|id| *id != entry_id);
        self.history.retain(|id| *id != entry_id);
        if !was_current {
            if pos < self.cursor {
                self.cursor -= 1;
            }
            return RemoveOutcome11::Removed;
        }
        if self.order.is_empty() {
            self.cursor = 0;
            self.stopped = true;
            return RemoveOutcome11::RemovedCurrentStopped;
        }
        if pos < self.order.len() {
            self.cursor = pos;
            return RemoveOutcome11::RemovedCurrent {
                now_playing: self.order[pos],
            };
        }
        // Removed the last entry while it played.
        if self.repeat == MPMusicRepeatMode::All {
            self.cursor = 0;
            RemoveOutcome11::RemovedCurrent {
                now_playing: self.order[0],
            }
        } else {
            self.cursor = self.order.len() - 1;
            self.stopped = true;
            RemoveOutcome11::RemovedCurrentStopped
        }
    }

    /// Jump playback to an entry in the queue. History
    /// becomes the order prefix before the target, so
    /// Previous walks back through it.
    pub fn jump_to11(&mut self, entry_id: u64) -> Option<u64> {
        let pos = self.order.iter().position(|id| *id == entry_id)?;
        self.history = self.order[..pos].to_vec();
        self.cursor = pos;
        self.stopped = false;
        Some(entry_id)
    }

    /// Replace the queue. When the now-playing entry
    /// survives in the new queue (same entry id), it
    /// keeps playing and the new order is built around
    /// it; otherwise playback moves to the new queue's
    /// first entry.
    pub fn replace_queue11(&mut self, entries: Vec<QueueEntry11>) -> ReplaceOutcome11 {
        let current = self.now_playing11();
        let seed = self.rng.next_u64();
        let repeat = self.repeat;
        let shuffle = self.shuffle;
        *self = Self::new11(entries, current, repeat, shuffle, seed);
        match (current, self.now_playing11()) {
            (_, None) => ReplaceOutcome11::Emptied,
            (Some(id), Some(now)) if id == now => ReplaceOutcome11::KeptCurrent(id),
            (_, Some(now)) => ReplaceOutcome11::CurrentDropped { now_playing: now },
        }
    }

    /// Toggle shuffle. Turning it on shuffles only the
    /// upcoming tail (artist-separated, avoiding the
    /// current artist first); turning it off restores
    /// the upcoming tail to original queue order. The
    /// current entry and history do not move.
    pub fn set_shuffle11(&mut self, shuffle: MPMusicShuffleMode) {
        if shuffle == self.shuffle {
            return;
        }
        self.shuffle = shuffle;
        if self.order.is_empty() || self.stopped {
            return;
        }
        let current = self.order[self.cursor];
        let tail_ids: Vec<u64> = self.order[self.cursor + 1..].to_vec();
        let tail_entries: Vec<QueueEntry11> = tail_ids
            .iter()
            .filter_map(|id| self.entry11(*id).cloned())
            .collect();
        let new_tail: Vec<u64> = if shuffle == MPMusicShuffleMode::Off {
            // Original order, restricted to the tail.
            self.original_order
                .iter()
                .filter(|id| tail_ids.contains(id))
                .copied()
                .collect()
        } else {
            let seed = self.rng.next_u64();
            let (mut order, _) = artist_separated_order11(&tail_entries, None, seed);
            // Do not open the tail with the current
            // track's artist when an alternative exists.
            if let (Some(first), Some(current_entry)) =
                (order.first().copied(), self.entry11(current))
            {
                if let Some(first_entry) = self.entry11(first) {
                    if first_entry.artist == current_entry.artist && order.len() > 1 {
                        if let Some(swap_pos) = order.iter().position(|id| {
                            self.entry11(*id)
                                .map_or(false, |e| e.artist != current_entry.artist)
                        }) {
                            order.swap(0, swap_pos);
                        }
                    }
                }
            }
            order
        };
        self.order.truncate(self.cursor + 1);
        self.order.extend(new_tail);
    }

    pub fn set_repeat11(&mut self, repeat: MPMusicRepeatMode) {
        self.repeat = repeat;
    }

    /// The next `count` entry ids in play order.
    /// Under repeat-all the preview wraps through the
    /// current order (a reshuffle on wrap is not
    /// predicted).
    pub fn upcoming11(&self, count: usize) -> Vec<u64> {
        if self.order.is_empty() || self.stopped {
            return Vec::new();
        }
        let mut out = Vec::new();
        let mut index = self.cursor + 1;
        while out.len() < count {
            if index >= self.order.len() {
                if self.repeat == MPMusicRepeatMode::All {
                    index = 0;
                } else {
                    break;
                }
            }
            out.push(self.order[index]);
            index += 1;
            if index == self.cursor + 1 && self.repeat != MPMusicRepeatMode::All {
                break;
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries11(spec: &[(&str, u64)]) -> Vec<QueueEntry11> {
        spec.iter()
            .enumerate()
            .map(|(i, (artist, media))| {
                QueueEntry11::new11(i as u64 + 1, *media, artist)
            })
            .collect()
    }

    fn artist_of11(entries: &[QueueEntry11], id: u64) -> &str {
        &entries.iter().find(|e| e.entry_id == id).unwrap().artist
    }

    #[test]
    fn artist_separation_avoids_adjacent_repeats() {
        let entries = entries11(&[
            ("A", 1),
            ("A", 2),
            ("A", 3),
            ("B", 4),
            ("B", 5),
            ("C", 6),
        ]);
        let (order, unavoidable) = artist_separated_order11(&entries, None, 42);
        assert_eq!(order.len(), 6);
        assert_eq!(unavoidable, 0);
        for w in order.windows(2) {
            assert_ne!(
                artist_of11(&entries, w[0]),
                artist_of11(&entries, w[1]),
                "adjacent repeat in {order:?}"
            );
        }
        // Deterministic for a seed.
        let (again, _) = artist_separated_order11(&entries, None, 42);
        assert_eq!(order, again);
    }

    #[test]
    fn artist_separation_counts_unavoidable() {
        // Four A tracks and one B: A B A A A has two
        // unavoidable adjacencies.
        let entries = entries11(&[("A", 1), ("A", 2), ("A", 3), ("A", 4), ("B", 5)]);
        let (order, unavoidable) = artist_separated_order11(&entries, None, 7);
        assert_eq!(unavoidable, 2);
        let adjacencies = order
            .windows(2)
            .filter(|w| artist_of11(&entries, w[0]) == artist_of11(&entries, w[1]))
            .count();
        assert_eq!(adjacencies, 2);
        // A pinned first entry leads.
        let (order, _) = artist_separated_order11(&entries, Some(5), 7);
        assert_eq!(order[0], 5);
    }

    #[test]
    fn advance_matrix_repeat_modes() {
        let entries = entries11(&[("A", 1), ("B", 2)]);
        // Repeat one: automatic advance replays, manual
        // next moves on.
        let mut queue = QueueOrder11::new11(
            entries.clone(),
            None,
            MPMusicRepeatMode::One,
            MPMusicShuffleMode::Off,
            1,
        );
        assert_eq!(queue.advance11(true), AdvanceOutcome11::Replayed(1));
        assert_eq!(queue.advance11(false), AdvanceOutcome11::Played(2));
        // Manual next at the end with repeat one: the
        // queue is over (repeat-one does not wrap a
        // manual skip).
        assert_eq!(queue.advance11(false), AdvanceOutcome11::Stopped);
        assert!(queue.is_stopped11());
        // Advance after stop restarts the queue.
        assert_eq!(queue.advance11(false), AdvanceOutcome11::Played(1));

        // Repeat all wraps.
        let mut queue = QueueOrder11::new11(
            entries.clone(),
            None,
            MPMusicRepeatMode::All,
            MPMusicShuffleMode::Off,
            1,
        );
        assert_eq!(queue.advance11(true), AdvanceOutcome11::Played(2));
        assert_eq!(queue.advance11(true), AdvanceOutcome11::Wrapped(1));

        // Repeat off stops at the end.
        let mut queue = QueueOrder11::new11(
            entries,
            None,
            MPMusicRepeatMode::Off,
            MPMusicShuffleMode::Off,
            1,
        );
        assert_eq!(queue.advance11(true), AdvanceOutcome11::Played(2));
        assert_eq!(queue.advance11(true), AdvanceOutcome11::Stopped);
        assert_eq!(queue.now_playing11(), None);
    }

    #[test]
    fn wrap_reshuffle_avoids_just_finished_opener() {
        let entries = entries11(&[("A", 1), ("B", 2), ("C", 3), ("D", 4)]);
        let mut queue = QueueOrder11::new11(
            entries,
            None,
            MPMusicRepeatMode::All,
            MPMusicShuffleMode::Songs,
            9,
        );
        let mut last = queue.now_playing11().unwrap();
        for _ in 0..3 {
            match queue.advance11(true) {
                AdvanceOutcome11::Played(id) => last = id,
                other => panic!("expected Played, got {other:?}"),
            }
        }
        match queue.advance11(true) {
            AdvanceOutcome11::Wrapped(id) => assert_ne!(id, last),
            other => panic!("expected Wrapped, got {other:?}"),
        }
    }

    #[test]
    fn play_next_inserts_without_reshuffling() {
        let entries = entries11(&[("A", 1), ("B", 2), ("C", 3), ("D", 4)]);
        let mut queue = QueueOrder11::new11(
            entries,
            None,
            MPMusicRepeatMode::Off,
            MPMusicShuffleMode::Songs,
            3,
        );
        let before = queue.order11().to_vec();
        let current = queue.now_playing11().unwrap();
        // Move the last entry to play next.
        let last = *before.last().unwrap();
        let moved = QueueEntry11::new11(last, 99, "Z");
        assert_eq!(queue.play_next11(moved), last);
        let after = queue.order11();
        assert_eq!(after[0], current);
        assert_eq!(after[1], last);
        // The middle keeps its relative order.
        let middle_before: Vec<u64> = before[1..before.len() - 1].to_vec();
        assert_eq!(&after[2..], &middle_before[..]);
        assert_eq!(queue.advance11(false), AdvanceOutcome11::Played(last));
    }

    #[test]
    fn remove_current_advances_playback() {
        let entries = entries11(&[("A", 1), ("B", 2), ("C", 3)]);
        let mut queue = QueueOrder11::new11(
            entries,
            None,
            MPMusicRepeatMode::Off,
            MPMusicShuffleMode::Off,
            1,
        );
        assert_eq!(queue.advance11(false), AdvanceOutcome11::Played(2));
        assert_eq!(
            queue.remove11(2),
            RemoveOutcome11::RemovedCurrent { now_playing: 3 }
        );
        assert_eq!(queue.now_playing11(), Some(3));
        // Removing the last entry while it plays stops
        // playback under repeat off.
        assert_eq!(queue.remove11(3), RemoveOutcome11::RemovedCurrentStopped);
        assert_eq!(queue.now_playing11(), None);
        assert_eq!(queue.remove11(42), RemoveOutcome11::NotFound);
        // Removing an upcoming entry keeps playback.
        let entries = entries11(&[("A", 1), ("B", 2), ("C", 3)]);
        let mut queue = QueueOrder11::new11(
            entries,
            None,
            MPMusicRepeatMode::Off,
            MPMusicShuffleMode::Off,
            1,
        );
        assert_eq!(queue.remove11(3), RemoveOutcome11::Removed);
        assert_eq!(queue.now_playing11(), Some(1));
        assert_eq!(queue.upcoming11(5), [2]);
    }

    #[test]
    fn replace_queue_keeps_surviving_current() {
        let entries = entries11(&[("A", 1), ("B", 2), ("C", 3)]);
        let mut queue = QueueOrder11::new11(
            entries,
            None,
            MPMusicRepeatMode::Off,
            MPMusicShuffleMode::Off,
            1,
        );
        assert_eq!(queue.advance11(false), AdvanceOutcome11::Played(2));
        // New queue still contains entry 2.
        let replacement = vec![
            QueueEntry11::new11(2, 2, "B"),
            QueueEntry11::new11(7, 7, "G"),
            QueueEntry11::new11(8, 8, "H"),
        ];
        assert_eq!(
            queue.replace_queue11(replacement),
            ReplaceOutcome11::KeptCurrent(2)
        );
        assert_eq!(queue.now_playing11(), Some(2));
        // New queue without entry 2 drops to its first.
        let replacement = vec![
            QueueEntry11::new11(9, 9, "I"),
            QueueEntry11::new11(10, 10, "J"),
        ];
        assert_eq!(
            queue.replace_queue11(replacement),
            ReplaceOutcome11::CurrentDropped { now_playing: 9 }
        );
        assert_eq!(queue.replace_queue11(Vec::new()), ReplaceOutcome11::Emptied);
        assert_eq!(queue.advance11(false), AdvanceOutcome11::Empty);
    }

    #[test]
    fn shuffle_toggle_only_reorders_the_tail() {
        let entries = entries11(&[
            ("A", 1),
            ("A", 2),
            ("B", 3),
            ("B", 4),
            ("C", 5),
            ("C", 6),
        ]);
        let mut queue = QueueOrder11::new11(
            entries.clone(),
            None,
            MPMusicRepeatMode::Off,
            MPMusicShuffleMode::Off,
            5,
        );
        assert_eq!(queue.advance11(false), AdvanceOutcome11::Played(2));
        queue.set_shuffle11(MPMusicShuffleMode::Songs);
        // Played prefix and current stay put.
        assert_eq!(&queue.order11()[..2], &[1, 2]);
        assert_eq!(queue.now_playing11(), Some(2));
        assert_eq!(queue.history11(), &[1]);
        // The tail avoids opening with artist A (the
        // current track's artist).
        let tail_first = queue.order11()[2];
        assert_ne!(artist_of11(&entries, tail_first), "A");
        // Toggling off restores original tail order.
        queue.set_shuffle11(MPMusicShuffleMode::Off);
        assert_eq!(&queue.order11()[2..], &[3, 4, 5, 6]);
    }

    #[test]
    fn previous_and_jump_semantics() {
        let entries = entries11(&[("A", 1), ("B", 2), ("C", 3), ("D", 4)]);
        let mut queue = QueueOrder11::new11(
            entries,
            None,
            MPMusicRepeatMode::Off,
            MPMusicShuffleMode::Off,
            1,
        );
        assert_eq!(queue.jump_to11(3), Some(3));
        assert_eq!(queue.history11(), &[1, 2]);
        // Past the restart threshold: restart.
        assert_eq!(queue.previous11(10.0), PreviousOutcome11::Restarted(3));
        // Early: step back through history.
        assert_eq!(queue.previous11(1.0), PreviousOutcome11::Played(2));
        assert_eq!(queue.previous11(1.0), PreviousOutcome11::Played(1));
        assert_eq!(queue.previous11(1.0), PreviousOutcome11::Restarted(1));
        assert_eq!(queue.jump_to11(99), None);
    }

    #[test]
    fn upcoming_wraps_only_under_repeat_all() {
        let entries = entries11(&[("A", 1), ("B", 2), ("C", 3)]);
        let mut queue = QueueOrder11::new11(
            entries.clone(),
            None,
            MPMusicRepeatMode::Off,
            MPMusicShuffleMode::Off,
            1,
        );
        assert_eq!(queue.upcoming11(5), [2, 3]);
        queue.set_repeat11(MPMusicRepeatMode::All);
        assert_eq!(queue.upcoming11(5), [2, 3, 1, 2, 3]);
    }
}
