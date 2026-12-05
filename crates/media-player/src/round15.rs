//! Media round 15: playback queue management.
//!
//! `PlaybackQueue15` is the stateful queue behind the
//! music player: a list of items, a current position,
//! a play history, and repeat and shuffle modes.
//! Shuffle is a deterministic seeded permutation of
//! the unplayed tail, so the same seed reproduces the
//! same order (the player reseeds on toggle). Edits
//! while playing (play-next insertion, removal,
//! reordering) never disturb the current item.
//! `advance15` distinguishes automatic advance (track
//! ended) from manual next: repeat-one replays only
//! on automatic advance. `previous15` applies the
//! three-second restart rule. The queue snapshots to
//! a restorable form and validates on restore, and
//! `preload_target15` names the item the player
//! should prepare for gapless playback.

/// Repeat mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepeatMode15 {
    Off,
    One,
    All,
}

/// One queued item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueItem15 {
    pub id: u64,
    pub title: String,
    pub duration_seconds: u64,
}

/// What an advance did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdvanceOutcome15 {
    /// Moved to the item at this queue index.
    MovedTo(usize),
    /// Repeat-one replayed the current item.
    Replayed,
    /// The queue ended; playback stops.
    Ended,
}

/// A restorable queue snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueSnapshot15 {
    pub item_ids: Vec<u64>,
    pub current_id: Option<u64>,
    pub repeat: RepeatMode15,
    pub shuffle: bool,
    pub shuffle_seed: u64,
    pub history_ids: Vec<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueueError15 {
    UnknownItem { id: u64 },
    DuplicateItem { id: u64 },
    IndexOutOfRange { index: usize },
    EmptyQueue,
    SnapshotUnknownItem { id: u64 },
    SnapshotCurrentMissing,
}

/// xorshift64* PRNG for deterministic shuffles.
fn next_random15(state: &mut u64) -> u64 {
    let mut x = *state;
    if x == 0 {
        x = 0x9e37_79b9_7f4a_7c15;
    }
    x ^= x >> 12;
    x ^= x << 25;
    x ^= x >> 27;
    *state = x;
    x.wrapping_mul(0x2545_f491_4f6c_dd1d)
}

/// The playback queue.
#[derive(Debug)]
pub struct PlaybackQueue15 {
    items: Vec<QueueItem15>,
    /// Playback order as indexes into `items`.
    order: Vec<usize>,
    /// Position within `order`.
    cursor: usize,
    /// Item indexes played, oldest first.
    history: Vec<usize>,
    pub repeat: RepeatMode15,
    pub shuffle: bool,
    shuffle_seed: u64,
    /// Seconds into the current item.
    pub position_seconds: f64,
}

impl Default for PlaybackQueue15 {
    fn default() -> Self {
        Self::new15()
    }
}

impl PlaybackQueue15 {
    pub fn new15() -> Self {
        PlaybackQueue15 {
            items: Vec::new(),
            order: Vec::new(),
            cursor: 0,
            history: Vec::new(),
            repeat: RepeatMode15::Off,
            shuffle: false,
            shuffle_seed: 1,
            position_seconds: 0.0,
        }
    }

    /// Load a queue and start at `start_id` (or the
    /// first item).
    pub fn load15(
        &mut self,
        items: Vec<QueueItem15>,
        start_id: Option<u64>,
    ) -> Result<(), QueueError15> {
        if items.is_empty() {
            return Err(QueueError15::EmptyQueue);
        }
        for (i, item) in items.iter().enumerate() {
            if items[..i].iter().any(|x| x.id == item.id) {
                return Err(QueueError15::DuplicateItem { id: item.id });
            }
        }
        let start = match start_id {
            Some(id) => items
                .iter()
                .position(|x| x.id == id)
                .ok_or(QueueError15::UnknownItem { id })?,
            None => 0,
        };
        self.items = items;
        self.order = (0..self.items.len()).collect();
        self.cursor = start;
        self.history = vec![start];
        self.position_seconds = 0.0;
        if self.shuffle {
            self.reshuffle_tail15();
        }
        Ok(())
    }

    fn reshuffle_tail15(&mut self) {
        // Fisher-Yates over the unplayed tail (cursor+1..).
        let mut state = self.shuffle_seed;
        let tail_start = self.cursor + 1;
        if tail_start >= self.order.len() {
            return;
        }
        for i in (tail_start + 1..self.order.len()).rev() {
            let span = (i - tail_start + 1) as u64;
            let j = tail_start + (next_random15(&mut state) % span) as usize;
            self.order.swap(i, j);
        }
        self.shuffle_seed = state;
    }

    /// Toggle shuffle. Turning it on shuffles the
    /// unplayed tail with the given seed; turning it
    /// off restores natural order after the current
    /// item.
    pub fn set_shuffle15(&mut self, on: bool, seed: u64) {
        self.shuffle = on;
        self.shuffle_seed = seed;
        let current = self.current_index15();
        let played: Vec<usize> = self.order[..=self.cursor].to_vec();
        let mut tail: Vec<usize> = (0..self.items.len())
            .filter(|i| !played.contains(i))
            .collect();
        if on {
            let mut state = seed;
            for i in (1..tail.len()).rev() {
                let j = (next_random15(&mut state) % (i as u64 + 1)) as usize;
                tail.swap(i, j);
            }
            self.shuffle_seed = state;
        }
        self.order = played;
        self.order.extend(tail);
        debug_assert_eq!(self.current_index15(), current);
    }

    pub fn current_index15(&self) -> Option<usize> {
        self.order.get(self.cursor).copied()
    }

    pub fn current15(&self) -> Option<&QueueItem15> {
        self.current_index15().and_then(|i| self.items.get(i))
    }

    /// Item ids in playback order from the cursor.
    pub fn upcoming_ids15(&self) -> Vec<u64> {
        self.order[self.cursor.min(self.order.len())..]
            .iter()
            .map(|&i| self.items[i].id)
            .collect()
    }

    /// Advance to the next item. `automatic` is true
    /// when the current track ended on its own.
    pub fn advance15(&mut self, automatic: bool) -> AdvanceOutcome15 {
        if self.order.is_empty() {
            return AdvanceOutcome15::Ended;
        }
        if automatic && self.repeat == RepeatMode15::One {
            self.position_seconds = 0.0;
            return AdvanceOutcome15::Replayed;
        }
        if self.cursor + 1 < self.order.len() {
            self.cursor += 1;
            self.history.push(self.order[self.cursor]);
            self.position_seconds = 0.0;
            return AdvanceOutcome15::MovedTo(self.order[self.cursor]);
        }
        if self.repeat == RepeatMode15::All {
            self.cursor = 0;
            if self.shuffle {
                // Reshuffle everything, avoiding the
                // just-finished item as the opener.
                let finished = *self.history.last().unwrap_or(&0);
                let mut all: Vec<usize> = (0..self.items.len()).collect();
                let mut state = self.shuffle_seed;
                for i in (1..all.len()).rev() {
                    let j = (next_random15(&mut state) % (i as u64 + 1)) as usize;
                    all.swap(i, j);
                }
                if all.len() > 1 && all[0] == finished {
                    all.swap(0, 1);
                }
                self.order = all;
                self.shuffle_seed = state;
            }
            self.history.push(self.order[0]);
            self.position_seconds = 0.0;
            return AdvanceOutcome15::MovedTo(self.order[0]);
        }
        AdvanceOutcome15::Ended
    }

    /// Previous: past three seconds into the track it
    /// restarts the track; otherwise it walks the
    /// history back.
    pub fn previous15(&mut self) -> AdvanceOutcome15 {
        if self.order.is_empty() {
            return AdvanceOutcome15::Ended;
        }
        if self.position_seconds > 3.0 {
            self.position_seconds = 0.0;
            return AdvanceOutcome15::Replayed;
        }
        if self.history.len() < 2 {
            self.position_seconds = 0.0;
            return AdvanceOutcome15::Replayed;
        }
        self.history.pop();
        let target = *self.history.last().unwrap();
        if let Some(pos) = self.order.iter().position(|&i| i == target) {
            self.cursor = pos;
        }
        self.position_seconds = 0.0;
        AdvanceOutcome15::MovedTo(target)
    }

    /// Insert an item to play next (right after the
    /// current item). An item already queued moves.
    pub fn play_next15(&mut self, item: QueueItem15) {
        let idx = match self.items.iter().position(|x| x.id == item.id) {
            Some(i) => {
                self.items[i] = item;
                i
            }
            None => {
                self.items.push(item);
                self.items.len() - 1
            }
        };
        self.order.retain(|&i| i != idx);
        let insert_at = (self.cursor + 1).min(self.order.len());
        self.order.insert(insert_at, idx);
    }

    /// Append an item at the end of the queue.
    pub fn enqueue15(&mut self, item: QueueItem15) -> Result<(), QueueError15> {
        if self.items.iter().any(|x| x.id == item.id) {
            return Err(QueueError15::DuplicateItem { id: item.id });
        }
        self.items.push(item);
        self.order.push(self.items.len() - 1);
        Ok(())
    }

    /// Remove an item. Removing the current item
    /// advances to the next one (or ends the queue).
    pub fn remove15(&mut self, id: u64) -> Result<AdvanceOutcome15, QueueError15> {
        let idx = self
            .items
            .iter()
            .position(|x| x.id == id)
            .ok_or(QueueError15::UnknownItem { id })?;
        let was_current = self.current_index15() == Some(idx);
        self.order.retain(|&i| i != idx);
        self.history.retain(|&i| i != idx);
        // Indexes above idx shift down by one.
        for i in self.order.iter_mut().chain(self.history.iter_mut()) {
            if *i > idx {
                *i -= 1;
            }
        }
        self.items.remove(idx);
        if self.order.is_empty() {
            self.cursor = 0;
            return Ok(AdvanceOutcome15::Ended);
        }
        if was_current {
            if self.cursor >= self.order.len() {
                self.cursor = self.order.len() - 1;
            }
            self.history.push(self.order[self.cursor]);
            self.position_seconds = 0.0;
            return Ok(AdvanceOutcome15::MovedTo(self.order[self.cursor]));
        }
        if self.cursor >= self.order.len() {
            self.cursor = self.order.len() - 1;
        }
        Ok(AdvanceOutcome15::MovedTo(self.order[self.cursor]))
    }

    /// Move an upcoming item to a new queue position
    /// (position counted from the cursor). The current
    /// item cannot move.
    pub fn move_upcoming15(&mut self, id: u64, to: usize) -> Result<(), QueueError15> {
        let idx = self
            .items
            .iter()
            .position(|x| x.id == id)
            .ok_or(QueueError15::UnknownItem { id })?;
        let from = self
            .order
            .iter()
            .position(|&i| i == idx)
            .ok_or(QueueError15::UnknownItem { id })?;
        if from <= self.cursor {
            return Err(QueueError15::IndexOutOfRange { index: from });
        }
        let target = self.cursor + 1 + to;
        if target >= self.order.len() {
            return Err(QueueError15::IndexOutOfRange { index: target });
        }
        self.order.remove(from);
        self.order.insert(target, idx);
        Ok(())
    }

    /// The item to preload for gapless playback: the
    /// next item under the current repeat/shuffle
    /// rules, or None at the end without repeat-all.
    /// Repeat-one preloads the current item.
    pub fn preload_target15(&self) -> Option<u64> {
        if self.order.is_empty() {
            return None;
        }
        if self.repeat == RepeatMode15::One {
            return self.current15().map(|i| i.id);
        }
        if self.cursor + 1 < self.order.len() {
            return Some(self.items[self.order[self.cursor + 1]].id);
        }
        if self.repeat == RepeatMode15::All {
            return Some(self.items[self.order[0]].id);
        }
        None
    }

    /// Seconds of playback left, counting the rest of
    /// the current item at the given rate.
    pub fn remaining_seconds15(&self, rate: f64) -> f64 {
        let rate = if rate <= 0.0 { 1.0 } else { rate };
        let mut total = 0.0;
        for (n, &idx) in self.order[self.cursor.min(self.order.len())..]
            .iter()
            .enumerate()
        {
            let duration = self.items[idx].duration_seconds as f64;
            if n == 0 {
                total += (duration - self.position_seconds).max(0.0) / rate;
            } else {
                total += duration / rate;
            }
        }
        total
    }

    pub fn snapshot15(&self) -> QueueSnapshot15 {
        QueueSnapshot15 {
            item_ids: self.order.iter().map(|&i| self.items[i].id).collect(),
            current_id: self.current15().map(|i| i.id),
            repeat: self.repeat,
            shuffle: self.shuffle,
            shuffle_seed: self.shuffle_seed,
            history_ids: self.history.iter().map(|&i| self.items[i].id).collect(),
        }
    }

    /// Restore a snapshot against a catalog. Every
    /// snapshotted id must exist in the catalog, and
    /// the current id must be one of the queued ids.
    pub fn restore15(
        &mut self,
        snapshot: &QueueSnapshot15,
        catalog: &[QueueItem15],
    ) -> Result<(), QueueError15> {
        let find = |id: u64| {
            catalog
                .iter()
                .find(|x| x.id == id)
                .cloned()
                .ok_or(QueueError15::SnapshotUnknownItem { id })
        };
        let mut items = Vec::new();
        for id in &snapshot.item_ids {
            items.push(find(*id)?);
        }
        for id in &snapshot.history_ids {
            find(*id)?;
        }
        let cursor = match snapshot.current_id {
            Some(id) => snapshot
                .item_ids
                .iter()
                .position(|x| *x == id)
                .ok_or(QueueError15::SnapshotCurrentMissing)?,
            None => 0,
        };
        self.history = snapshot
            .history_ids
            .iter()
            .filter_map(|id| snapshot.item_ids.iter().position(|x| x == id))
            .collect();
        self.items = items;
        self.order = (0..self.items.len()).collect();
        self.cursor = cursor;
        self.repeat = snapshot.repeat;
        self.shuffle = snapshot.shuffle;
        self.shuffle_seed = snapshot.shuffle_seed;
        self.position_seconds = 0.0;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items15(n: u64) -> Vec<QueueItem15> {
        (1..=n)
            .map(|id| QueueItem15 {
                id,
                title: format!("Track {id}"),
                duration_seconds: 100,
            })
            .collect()
    }

    fn queue15(n: u64) -> PlaybackQueue15 {
        let mut q = PlaybackQueue15::new15();
        q.load15(items15(n), None).unwrap();
        q
    }

    #[test]
    fn load_and_advance_walk_the_queue() {
        let mut q = queue15(3);
        assert_eq!(q.current15().unwrap().id, 1);
        assert_eq!(q.advance15(true), AdvanceOutcome15::MovedTo(1));
        assert_eq!(q.current15().unwrap().id, 2);
        assert_eq!(q.advance15(false), AdvanceOutcome15::MovedTo(2));
        assert_eq!(q.advance15(true), AdvanceOutcome15::Ended);
        assert_eq!(q.upcoming_ids15(), vec![3]);
    }

    #[test]
    fn load_refuses_duplicates_and_unknown_start() {
        let mut q = PlaybackQueue15::new15();
        let mut dup = items15(2);
        dup.push(dup[0].clone());
        assert_eq!(
            q.load15(dup, None),
            Err(QueueError15::DuplicateItem { id: 1 })
        );
        assert_eq!(
            q.load15(items15(2), Some(99)),
            Err(QueueError15::UnknownItem { id: 99 })
        );
        assert_eq!(q.load15(vec![], None), Err(QueueError15::EmptyQueue));
        q.load15(items15(3), Some(2)).unwrap();
        assert_eq!(q.current15().unwrap().id, 2);
    }

    #[test]
    fn repeat_one_replays_only_on_automatic_advance() {
        let mut q = queue15(2);
        q.repeat = RepeatMode15::One;
        q.position_seconds = 99.0;
        assert_eq!(q.advance15(true), AdvanceOutcome15::Replayed);
        assert_eq!(q.current15().unwrap().id, 1);
        assert_eq!(q.position_seconds, 0.0);
        // Manual next still moves.
        assert_eq!(q.advance15(false), AdvanceOutcome15::MovedTo(1));
        assert_eq!(q.preload_target15(), Some(2));
    }

    #[test]
    fn repeat_all_wraps_and_reshuffles() {
        let mut q = queue15(3);
        q.repeat = RepeatMode15::All;
        q.advance15(true);
        q.advance15(true);
        assert_eq!(q.current15().unwrap().id, 3);
        assert_eq!(q.advance15(true), AdvanceOutcome15::MovedTo(0));
        assert_eq!(q.current15().unwrap().id, 1);
        // With shuffle, the wrap avoids reopening with
        // the just-finished track.
        let mut q = queue15(5);
        q.repeat = RepeatMode15::All;
        q.set_shuffle15(true, 42);
        let mut finished = 0;
        for _ in 0..5 {
            finished = q.current15().unwrap().id;
            q.advance15(true);
        }
        assert_ne!(q.current15().unwrap().id, finished);
    }

    #[test]
    fn previous_uses_history_and_three_second_rule() {
        let mut q = queue15(3);
        q.advance15(true);
        q.advance15(true);
        q.position_seconds = 10.0;
        assert_eq!(q.previous15(), AdvanceOutcome15::Replayed);
        assert_eq!(q.current15().unwrap().id, 3);
        q.position_seconds = 1.0;
        assert_eq!(q.previous15(), AdvanceOutcome15::MovedTo(1));
        assert_eq!(q.current15().unwrap().id, 2);
        q.position_seconds = 0.0;
        assert_eq!(q.previous15(), AdvanceOutcome15::MovedTo(0));
        // No history left: restart.
        assert_eq!(q.previous15(), AdvanceOutcome15::Replayed);
    }

    #[test]
    fn shuffle_is_deterministic_and_keeps_current() {
        let mut a = queue15(8);
        let mut b = queue15(8);
        a.set_shuffle15(true, 7);
        b.set_shuffle15(true, 7);
        assert_eq!(a.upcoming_ids15(), b.upcoming_ids15());
        assert_eq!(a.current15().unwrap().id, 1);
        let mut ids = a.upcoming_ids15();
        ids.sort();
        assert_eq!(ids, vec![1, 2, 3, 4, 5, 6, 7, 8]);
        // Unshuffle restores natural order after current.
        a.advance15(true);
        a.set_shuffle15(false, 0);
        let upcoming = a.upcoming_ids15();
        assert_eq!(upcoming[0], a.current15().unwrap().id);
        let tail = &upcoming[1..];
        let mut sorted = tail.to_vec();
        sorted.sort();
        assert_eq!(tail, sorted.as_slice());
    }

    #[test]
    fn play_next_inserts_and_moves() {
        let mut q = queue15(3);
        q.play_next15(QueueItem15 {
            id: 9,
            title: "New".into(),
            duration_seconds: 50,
        });
        assert_eq!(q.upcoming_ids15(), vec![1, 9, 2, 3]);
        // Playing an existing item next moves it.
        q.play_next15(items15(3)[2].clone());
        assert_eq!(q.upcoming_ids15(), vec![1, 3, 9, 2]);
        assert_eq!(q.current15().unwrap().id, 1);
    }

    #[test]
    fn removal_of_current_advances() {
        let mut q = queue15(3);
        q.advance15(true);
        assert_eq!(q.remove15(2).unwrap(), AdvanceOutcome15::MovedTo(1));
        assert_eq!(q.current15().unwrap().id, 3);
        q.remove15(3).unwrap();
        assert_eq!(q.current15().unwrap().id, 1);
        assert_eq!(
            q.remove15(99),
            Err(QueueError15::UnknownItem { id: 99 })
        );
        q.remove15(1).unwrap();
        assert!(q.current15().is_none());
        assert_eq!(q.advance15(true), AdvanceOutcome15::Ended);
    }

    #[test]
    fn move_upcoming_reorders_tail_only() {
        let mut q = queue15(4);
        q.move_upcoming15(4, 0).unwrap();
        assert_eq!(q.upcoming_ids15(), vec![1, 4, 2, 3]);
        // The current item cannot move.
        assert!(matches!(
            q.move_upcoming15(1, 0),
            Err(QueueError15::IndexOutOfRange { .. })
        ));
        assert!(matches!(
            q.move_upcoming15(2, 9),
            Err(QueueError15::IndexOutOfRange { .. })
        ));
    }

    #[test]
    fn preload_and_remaining_time() {
        let mut q = queue15(3);
        assert_eq!(q.preload_target15(), Some(2));
        q.position_seconds = 40.0;
        assert_eq!(q.remaining_seconds15(1.0), 260.0);
        assert_eq!(q.remaining_seconds15(2.0), 130.0);
        q.advance15(true);
        q.advance15(true);
        assert_eq!(q.preload_target15(), None);
        q.repeat = RepeatMode15::All;
        assert_eq!(q.preload_target15(), Some(1));
    }

    #[test]
    fn snapshot_restore_round_trips() {
        let mut q = queue15(4);
        q.repeat = RepeatMode15::All;
        q.set_shuffle15(true, 11);
        q.advance15(true);
        let snapshot = q.snapshot15();
        let mut restored = PlaybackQueue15::new15();
        restored.restore15(&snapshot, &items15(4)).unwrap();
        assert_eq!(restored.upcoming_ids15(), q.upcoming_ids15());
        assert_eq!(restored.current15().unwrap().id, q.current15().unwrap().id);
        assert_eq!(restored.repeat, RepeatMode15::All);
        // Unknown catalog id refuses.
        let mut bad = snapshot.clone();
        bad.item_ids.push(99);
        assert_eq!(
            restored.restore15(&bad, &items15(4)),
            Err(QueueError15::SnapshotUnknownItem { id: 99 })
        );
        let mut bad = snapshot;
        bad.current_id = Some(99);
        assert_eq!(
            restored.restore15(&bad, &items15(4)),
            Err(QueueError15::SnapshotCurrentMissing)
        );
    }
}
