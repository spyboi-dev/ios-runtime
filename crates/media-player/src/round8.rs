//! Media Player round 8: now-playing info rate
//! interpolation.
//!
//! Round 2 snapshots now-playing info as a static
//! elapsed/rate pair. The system actually publishes an
//! anchor — an elapsed time at a moment, plus a rate —
//! and every consumer (lock screen, watch, CarPlay)
//! interpolates the live position from that anchor
//! until fresher info arrives. `NowPlayingClock8` is
//! that anchor: `elapsed_at8(now)` extrapolates and
//! clamps to the item, rate changes and seeks
//! re-anchor, and info that has gone unrefreshed while
//! playing past a threshold reads as stale.
//!
//! Remote skip commands move by an interval (15 s by
//! default) from the interpolated position. Skipping
//! past the end reports `SkipOutcome8::NextItem`
//! instead of landing past the item; skipping back
//! past the start reports `PreviousItem`. Chapter
//! markers ride on the same clock: the current
//! chapter, the next chapter's start, and a previous
//! target with the three-second restart rule — more
//! than three seconds into a chapter, Previous goes
//! to the chapter start, otherwise to the chapter
//! before.
//!
//! The clock syncs both ways with
//! `MPMusicPlayerController`: `from_player8` anchors
//! from the player's item, position, and state, and
//! `apply_to_player8` seeks the player to the clock's
//! interpolated position.

use crate::round2::NowPlayingSnapshot;
use crate::{MPMusicPlaybackState, MPMusicPlayerController, MediaPlayerError};

/// Default remote skip interval, seconds.
pub const DEFAULT_SKIP_INTERVAL_SECS8: f64 = 15.0;

/// Seconds into a chapter past which Previous restarts
/// the chapter instead of stepping to the one before.
pub const CHAPTER_RESTART_THRESHOLD_SECS8: f64 = 3.0;

const EPSILON8: f64 = 1e-9;

/// One chapter marker on an item.
#[derive(Debug, Clone, PartialEq)]
pub struct Chapter8 {
    pub start_secs: f64,
    pub title: String,
}

impl Chapter8 {
    pub fn new8(start_secs: f64, title: &str) -> Self {
        Self {
            start_secs,
            title: title.to_string(),
        }
    }
}

/// What a remote skip did.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SkipOutcome8 {
    /// Landed at this elapsed time inside the item.
    Landed(f64),
    /// The skip ran past the end: advance the queue.
    NextItem,
    /// The skip ran past the start: go to the previous
    /// item.
    PreviousItem,
}

/// A now-playing anchor: elapsed time at a moment, the
/// rate it advances at, the item's duration, and its
/// chapters. All times are caller-clock seconds.
#[derive(Debug, Clone, PartialEq)]
pub struct NowPlayingClock8 {
    pub item_id: u64,
    pub duration_secs: f64,
    elapsed_at_anchor: f64,
    anchor_time: f64,
    rate: f64,
    chapters: Vec<Chapter8>,
}

fn clean_rate8(rate: f64) -> f64 {
    if rate.is_finite() {
        rate.max(0.0)
    } else {
        0.0
    }
}

impl NowPlayingClock8 {
    /// Anchor `elapsed_secs` at `now`, advancing at
    /// `rate` (1.0 playing, 0.0 paused). Elapsed and
    /// duration clamp to a sane item.
    pub fn new8(
        item_id: u64,
        duration_secs: f64,
        elapsed_secs: f64,
        now: f64,
        rate: f64,
    ) -> Self {
        let duration = if duration_secs.is_finite() {
            duration_secs.max(0.0)
        } else {
            0.0
        };
        Self {
            item_id,
            duration_secs: duration,
            elapsed_at_anchor: elapsed_secs.clamp(0.0, duration),
            anchor_time: now,
            rate: clean_rate8(rate),
            chapters: Vec::new(),
        }
    }

    /// Attach chapter markers. Markers outside the item
    /// are dropped; the rest sort by start, and a
    /// duplicate start keeps the first title.
    pub fn with_chapters8(mut self, chapters: Vec<Chapter8>) -> Self {
        let mut kept: Vec<Chapter8> = chapters
            .into_iter()
            .filter(|c| {
                c.start_secs.is_finite()
                    && c.start_secs >= 0.0
                    && c.start_secs <= self.duration_secs
            })
            .collect();
        kept.sort_by(|a, b| a.start_secs.partial_cmp(&b.start_secs).unwrap());
        kept.dedup_by(|a, b| (a.start_secs - b.start_secs).abs() <= EPSILON8);
        self.chapters = kept;
        self
    }

    pub fn chapters8(&self) -> &[Chapter8] {
        &self.chapters
    }

    pub fn rate8(&self) -> f64 {
        self.rate
    }

    /// When the anchor was last set: the info's age at
    /// `now` is `now - anchor_time8()`.
    pub fn anchor_time8(&self) -> f64 {
        self.anchor_time
    }

    /// The interpolated position at `now`, clamped to
    /// the item.
    pub fn elapsed_at8(&self, now: f64) -> f64 {
        (self.elapsed_at_anchor + self.rate * (now - self.anchor_time))
            .clamp(0.0, self.duration_secs)
    }

    /// Re-anchor at the current interpolated position
    /// with a new rate.
    pub fn set_rate8(&mut self, now: f64, rate: f64) {
        self.elapsed_at_anchor = self.elapsed_at8(now);
        self.anchor_time = now;
        self.rate = clean_rate8(rate);
    }

    /// Pause: re-anchor with rate 0.
    pub fn pause8(&mut self, now: f64) {
        self.set_rate8(now, 0.0);
    }

    /// Resume at normal speed.
    pub fn resume8(&mut self, now: f64) {
        self.set_rate8(now, 1.0);
    }

    /// Seek to `to_secs` (clamped), keeping the rate.
    pub fn seek8(&mut self, now: f64, to_secs: f64) {
        self.elapsed_at_anchor = to_secs.clamp(0.0, self.duration_secs);
        self.anchor_time = now;
    }

    /// Replace the anchor with fresher published info.
    pub fn update8(&mut self, now: f64, elapsed_secs: f64, rate: f64) {
        self.elapsed_at_anchor = elapsed_secs.clamp(0.0, self.duration_secs);
        self.anchor_time = now;
        self.rate = clean_rate8(rate);
    }

    pub fn is_finished8(&self, now: f64) -> bool {
        self.duration_secs > 0.0 && self.elapsed_at8(now) >= self.duration_secs - EPSILON8
    }

    pub fn remaining8(&self, now: f64) -> f64 {
        (self.duration_secs - self.elapsed_at8(now)).max(0.0)
    }

    /// Elapsed as a fraction of the duration; 0.0 for a
    /// zero-duration item.
    pub fn progress_fraction8(&self, now: f64) -> f64 {
        if self.duration_secs <= 0.0 {
            0.0
        } else {
            (self.elapsed_at8(now) / self.duration_secs).clamp(0.0, 1.0)
        }
    }

    /// Whether the info is stale at `now`: unrefreshed
    /// for longer than `threshold_secs` while the rate
    /// says playback should be advancing. Paused info
    /// does not go stale — nothing is expected to move.
    pub fn is_stale8(&self, now: f64, threshold_secs: f64) -> bool {
        self.rate > 0.0 && (now - self.anchor_time) > threshold_secs
    }

    /// Skip forward by `interval_secs` from the
    /// interpolated position. Landing at or past the
    /// end reports `NextItem` and parks the clock at
    /// the end; the caller advances the queue.
    pub fn skip_forward8(&mut self, now: f64, interval_secs: f64) -> SkipOutcome8 {
        let target = self.elapsed_at8(now) + interval_secs.max(0.0);
        if target >= self.duration_secs - EPSILON8 {
            self.seek8(now, self.duration_secs);
            SkipOutcome8::NextItem
        } else {
            self.seek8(now, target);
            SkipOutcome8::Landed(target)
        }
    }

    /// Skip backward by `interval_secs`. Overshooting
    /// the start reports `PreviousItem` and parks the
    /// clock at 0; landing exactly on the start is a
    /// landing, not a previous-item signal.
    pub fn skip_backward8(&mut self, now: f64, interval_secs: f64) -> SkipOutcome8 {
        let target = self.elapsed_at8(now) - interval_secs.max(0.0);
        if target < -EPSILON8 {
            self.seek8(now, 0.0);
            SkipOutcome8::PreviousItem
        } else {
            let landed = target.max(0.0);
            self.seek8(now, landed);
            SkipOutcome8::Landed(landed)
        }
    }

    /// The chapter playing at `now`: the last marker at
    /// or before the interpolated position.
    pub fn chapter_at8(&self, now: f64) -> Option<&Chapter8> {
        let elapsed = self.elapsed_at8(now);
        self.chapters
            .iter()
            .rev()
            .find(|c| c.start_secs <= elapsed + EPSILON8)
    }

    pub fn chapter_index_at8(&self, now: f64) -> Option<usize> {
        let elapsed = self.elapsed_at8(now);
        self.chapters
            .iter()
            .rposition(|c| c.start_secs <= elapsed + EPSILON8)
    }

    /// The next chapter's start after the position at
    /// `now`, if any.
    pub fn next_chapter_start8(&self, now: f64) -> Option<f64> {
        let elapsed = self.elapsed_at8(now);
        self.chapters
            .iter()
            .map(|c| c.start_secs)
            .find(|start| *start > elapsed + EPSILON8)
    }

    /// Where Previous goes at `now`: the current
    /// chapter's start when more than three seconds
    /// into it, else the previous chapter's start, else
    /// the item start.
    pub fn previous_chapter_start8(&self, now: f64) -> f64 {
        let elapsed = self.elapsed_at8(now);
        let Some(index) = self.chapter_index_at8(now) else {
            return 0.0;
        };
        let current_start = self.chapters[index].start_secs;
        if elapsed - current_start > CHAPTER_RESTART_THRESHOLD_SECS8 {
            current_start
        } else if index > 0 {
            self.chapters[index - 1].start_secs
        } else {
            0.0
        }
    }

    /// Seek to a chapter by index; false when the index
    /// names no chapter.
    pub fn seek_to_chapter8(&mut self, now: f64, index: usize) -> bool {
        match self.chapters.get(index) {
            Some(chapter) => {
                let start = chapter.start_secs;
                self.seek8(now, start);
                true
            }
            None => false,
        }
    }

    /// The round 2 snapshot this clock publishes at
    /// `now` (titles are the item's, not the clock's,
    /// so they read as absent).
    pub fn snapshot8(&self, now: f64) -> NowPlayingSnapshot {
        NowPlayingSnapshot {
            title: None,
            artist: None,
            album: None,
            elapsed_secs: self.elapsed_at8(now),
            duration_secs: self.duration_secs,
            playback_rate: self.rate,
        }
    }

    /// Anchor from a round 2 snapshot for `item_id`.
    pub fn from_snapshot8(snapshot: &NowPlayingSnapshot, item_id: u64, now: f64) -> Self {
        Self::new8(
            item_id,
            snapshot.duration_secs,
            snapshot.elapsed_secs,
            now,
            snapshot.playback_rate,
        )
    }

    /// Anchor from a player's now-playing item,
    /// position, and state: playing (including seeking
    /// states) advances at 1.0, everything else holds.
    /// `None` when the player has no current item.
    pub fn from_player8(player: &MPMusicPlayerController, now: f64) -> Option<Self> {
        let item = player.now_playing_item()?;
        let rate = match player.playback_state() {
            MPMusicPlaybackState::Playing
            | MPMusicPlaybackState::SeekingForward
            | MPMusicPlaybackState::SeekingBackward => 1.0,
            _ => 0.0,
        };
        Some(Self::new8(
            item.id,
            item.duration_secs,
            player.current_playback_time(),
            now,
            rate,
        ))
    }

    /// Seek the player to this clock's interpolated
    /// position at `now`. The player must be on the
    /// clock's item; a mismatch is a typed error rather
    /// than a seek applied to the wrong track.
    pub fn apply_to_player8(
        &self,
        player: &mut MPMusicPlayerController,
        now: f64,
    ) -> Result<(), MediaPlayerError> {
        let item = player
            .now_playing_item()
            .ok_or(MediaPlayerError::NoNowPlayingItem)?;
        if item.id != self.item_id {
            return Err(MediaPlayerError::UnknownItem(self.item_id));
        }
        player.seek_to_time(self.elapsed_at8(now))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MPMediaItem;

    fn clock() -> NowPlayingClock8 {
        // 180 s item, anchored at 30 s at t=100, playing.
        NowPlayingClock8::new8(7, 180.0, 30.0, 100.0, 1.0)
    }

    fn chapters() -> Vec<Chapter8> {
        vec![
            Chapter8::new8(0.0, "Intro"),
            Chapter8::new8(60.0, "Middle"),
            Chapter8::new8(120.0, "Finale"),
        ]
    }

    #[test]
    fn interpolation_advances_and_clamps_to_duration() {
        let clock = clock();
        assert_eq!(clock.elapsed_at8(100.0), 30.0);
        assert_eq!(clock.elapsed_at8(145.0), 75.0);
        assert_eq!(clock.elapsed_at8(10_000.0), 180.0);
        assert!(clock.is_finished8(10_000.0));
        assert!(!clock.is_finished8(145.0));
        assert_eq!(clock.remaining8(145.0), 105.0);
        assert!((clock.progress_fraction8(145.0) - 75.0 / 180.0).abs() < 1e-9);
    }

    #[test]
    fn rate_changes_and_pause_reanchor() {
        let mut clock = clock();
        clock.set_rate8(110.0, 2.0); // at 40 s, double speed
        assert_eq!(clock.elapsed_at8(110.0), 40.0);
        assert_eq!(clock.elapsed_at8(120.0), 60.0);
        clock.pause8(120.0);
        assert_eq!(clock.rate8(), 0.0);
        assert_eq!(clock.elapsed_at8(500.0), 60.0);
        clock.resume8(500.0);
        assert_eq!(clock.elapsed_at8(510.0), 70.0);
        // A negative or non-finite rate holds position.
        clock.set_rate8(510.0, -1.0);
        assert_eq!(clock.rate8(), 0.0);
        assert_eq!(clock.elapsed_at8(600.0), 70.0);
    }

    #[test]
    fn seek_clamps_and_keeps_rate() {
        let mut clock = clock();
        clock.seek8(100.0, 90.0);
        assert_eq!(clock.elapsed_at8(110.0), 100.0);
        clock.seek8(110.0, 999.0);
        assert_eq!(clock.elapsed_at8(110.0), 180.0);
        assert!(clock.is_finished8(110.0));
        clock.seek8(110.0, -5.0);
        assert_eq!(clock.elapsed_at8(110.0), 0.0);
        assert_eq!(clock.rate8(), 1.0);
        assert_eq!(clock.progress_fraction8(110.0), 0.0);
    }

    #[test]
    fn stale_info_is_flagged_only_while_playing() {
        let mut clock = clock();
        assert!(!clock.is_stale8(130.0, 60.0));
        assert!(clock.is_stale8(161.0, 60.0));
        // A fresh update clears staleness.
        clock.update8(161.0, 91.0, 1.0);
        assert!(!clock.is_stale8(200.0, 60.0));
        // Paused info never goes stale.
        clock.pause8(200.0);
        assert!(!clock.is_stale8(10_000.0, 60.0));
    }

    #[test]
    fn skip_forward_lands_or_signals_next_item() {
        let mut clock = clock();
        assert_eq!(
            clock.skip_forward8(100.0, DEFAULT_SKIP_INTERVAL_SECS8),
            SkipOutcome8::Landed(45.0)
        );
        assert_eq!(clock.elapsed_at8(100.0), 45.0);
        // From 170 s a 15 s skip runs past the end.
        clock.seek8(100.0, 170.0);
        assert_eq!(
            clock.skip_forward8(100.0, DEFAULT_SKIP_INTERVAL_SECS8),
            SkipOutcome8::NextItem
        );
        assert_eq!(clock.elapsed_at8(100.0), 180.0);
        assert!(clock.is_finished8(100.0));
        // Skips read the interpolated position, not the anchor.
        let mut interpolated = NowPlayingClock8::new8(7, 180.0, 30.0, 100.0, 1.0);
        assert_eq!(
            interpolated.skip_forward8(160.0, DEFAULT_SKIP_INTERVAL_SECS8),
            SkipOutcome8::Landed(105.0)
        );
    }

    #[test]
    fn skip_backward_lands_or_signals_previous_item() {
        let mut clock = clock();
        assert_eq!(
            clock.skip_backward8(100.0, DEFAULT_SKIP_INTERVAL_SECS8),
            SkipOutcome8::Landed(15.0)
        );
        assert_eq!(
            clock.skip_backward8(100.0, DEFAULT_SKIP_INTERVAL_SECS8),
            SkipOutcome8::Landed(0.0)
        );
        // Already at the start: another skip back goes
        // to the previous item.
        assert_eq!(
            clock.skip_backward8(100.0, DEFAULT_SKIP_INTERVAL_SECS8),
            SkipOutcome8::PreviousItem
        );
        assert_eq!(clock.elapsed_at8(100.0), 0.0);
    }

    #[test]
    fn chapters_resolve_at_next_and_previous() {
        let mut clock = clock().with_chapters8(chapters());
        clock.seek8(100.0, 90.0);
        assert_eq!(clock.chapter_at8(100.0).unwrap().title, "Middle");
        assert_eq!(clock.chapter_index_at8(100.0), Some(1));
        assert_eq!(clock.next_chapter_start8(100.0), Some(120.0));
        // 30 s into Middle: Previous restarts Middle.
        assert_eq!(clock.previous_chapter_start8(100.0), 60.0);
        // 2 s into Middle: Previous steps to Intro.
        clock.seek8(100.0, 62.0);
        assert_eq!(clock.previous_chapter_start8(100.0), 0.0);
        // Inside the last chapter there is no next.
        clock.seek8(100.0, 150.0);
        assert_eq!(clock.next_chapter_start8(100.0), None);
        assert!(clock.seek_to_chapter8(100.0, 2));
        assert_eq!(clock.elapsed_at8(100.0), 120.0);
        assert!(!clock.seek_to_chapter8(100.0, 9));
    }

    #[test]
    fn chapters_are_filtered_sorted_and_deduped() {
        let clock = clock().with_chapters8(vec![
            Chapter8::new8(120.0, "Finale"),
            Chapter8::new8(-5.0, "Before"),
            Chapter8::new8(60.0, "Middle"),
            Chapter8::new8(60.0, "Duplicate"),
            Chapter8::new8(999.0, "After"),
            Chapter8::new8(0.0, "Intro"),
        ]);
        let titles: Vec<&str> = clock.chapters8().iter().map(|c| c.title.as_str()).collect();
        assert_eq!(titles, vec!["Intro", "Middle", "Finale"]);
        // Before the first marker there is no chapter.
        let late = NowPlayingClock8::new8(7, 180.0, 10.0, 0.0, 1.0)
            .with_chapters8(vec![Chapter8::new8(60.0, "Late")]);
        assert_eq!(late.chapter_at8(0.0), None);
        assert_eq!(late.previous_chapter_start8(0.0), 0.0);
        assert_eq!(late.next_chapter_start8(0.0), Some(60.0));
    }

    #[test]
    fn clock_syncs_from_and_to_player() {
        let mut player = MPMusicPlayerController::application_music_player();
        player.set_queue(vec![
            MPMediaItem::new(11, "One", "Ada", 180.0),
            MPMediaItem::new(12, "Two", "Ada", 200.0),
        ]);
        assert!(NowPlayingClock8::from_player8(&player, 0.0).is_none());
        player.play().unwrap();
        player.advance(30.0);
        let mut clock = NowPlayingClock8::from_player8(&player, 100.0).unwrap();
        assert_eq!(clock.item_id, 11);
        assert_eq!(clock.elapsed_at8(100.0), 30.0);
        assert_eq!(clock.elapsed_at8(110.0), 40.0);

        player.pause();
        let paused = NowPlayingClock8::from_player8(&player, 100.0).unwrap();
        assert_eq!(paused.rate8(), 0.0);
        assert_eq!(paused.elapsed_at8(200.0), 30.0);

        // Applying the clock seeks the player to the
        // interpolated position.
        clock.seek8(100.0, 90.0);
        clock.apply_to_player8(&mut player, 110.0).unwrap();
        assert_eq!(player.current_playback_time(), 100.0);

        // A clock for another item refuses to seek.
        let other = NowPlayingClock8::new8(12, 200.0, 0.0, 0.0, 1.0);
        assert!(matches!(
            other.apply_to_player8(&mut player, 0.0),
            Err(MediaPlayerError::UnknownItem(12))
        ));
        assert_eq!(player.current_playback_time(), 100.0);
    }

    #[test]
    fn snapshot_round_trips_through_the_clock() {
        let clock = clock();
        let snapshot = clock.snapshot8(145.0);
        assert_eq!(snapshot.elapsed_secs, 75.0);
        assert_eq!(snapshot.duration_secs, 180.0);
        assert_eq!(snapshot.playback_rate, 1.0);
        assert!(snapshot.is_live());
        let rebuilt = NowPlayingClock8::from_snapshot8(&snapshot, 7, 145.0);
        assert_eq!(rebuilt.elapsed_at8(155.0), 85.0);
        // Zero-duration items report no progress.
        let zero = NowPlayingClock8::new8(1, 0.0, 0.0, 0.0, 1.0);
        assert_eq!(zero.progress_fraction8(10.0), 0.0);
        assert!(!zero.is_finished8(10.0));
    }
}
