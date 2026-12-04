//! Media Player round 10: playback rate ladder
//! selection.
//!
//! Round 8's clock carries a continuous rate, but real
//! players do not accept arbitrary rates: an
//! `AVPlayerItem` reports what it can do
//! (`canPlayFastForward`, `canPlaySlowForward`,
//! `canPlayReverse`, and rate limits), and the remote
//! `changePlaybackRateCommand` advertises a discrete
//! `supportedPlaybackRates` ladder. A requested rate
//! snaps to the nearest supported rung, clamps at the
//! ladder ends, and either preserves pitch (time-domain
//! or spectral time-stretch) or shifts it (varispeed:
//! pitch moves by 12·log2(rate) semitones).
//!
//! `RateLadder10` is the ladder: sorted, deduplicated
//! supported rates with the pitch algorithm that will
//! render them. `select10` resolves a request —
//! clamp to the ladder's min/max, then nearest rung,
//! ties breaking toward the rung closer to normal
//! speed — and reports exactly what happened: the
//! selected rate, whether it clamped or snapped, and
//! the pitch shift the listener will hear. Rate 0 is
//! the pause rate, not a rung. Non-finite requests
//! are refused with a typed reason instead of
//! silently becoming 1.0. Negative rungs are reverse
//! playback, present only when the ladder carries
//! them; `constrained10` derives the ladder an item's
//! capabilities allow, always keeping 1.0.
//!
//! `RateController10` holds the current selection and
//! applies it: to a `NowPlayingClock8` (re-anchoring
//! at the selected forward rate), to the now-playing
//! info center's published rate, and to the player's
//! caller-driven clock — forward rates scale
//! `advance`, reverse rates walk the position back
//! across item boundaries and park at the queue start.
//! Step and cycle move along the ladder the way a
//! rate button does, and remaining-time math reads
//! through the selected rate.

use crate::query::MPNowPlayingInfoCenter;
use crate::round8::NowPlayingClock8;
use crate::{MPMusicPlaybackState, MPMusicPlayerController};

const EPSILON10: f64 = 1e-9;

/// How a rate change renders pitch
/// (`AVAudioTimePitchAlgorithm`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PitchAlgorithm10 {
    /// Pitch preserved, time-domain stretch.
    #[default]
    TimeDomain,
    /// Pitch preserved, spectral stretch.
    Spectral,
    /// Pitch follows speed: faster is higher.
    Varispeed,
}

impl PitchAlgorithm10 {
    pub fn preserves_pitch10(&self) -> bool {
        !matches!(self, PitchAlgorithm10::Varispeed)
    }

    /// Pitch shift in semitones heard at `rate`: zero
    /// when pitch is preserved, 12·log2(rate) under
    /// varispeed (reverse playback has no pitch).
    pub fn pitch_shift_semitones10(&self, rate: f64) -> f64 {
        if self.preserves_pitch10() || rate <= 0.0 {
            0.0
        } else {
            12.0 * rate.log2()
        }
    }
}

/// What an item can do, in `AVPlayerItem` terms.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RateCapabilities10 {
    pub can_play_fast_forward: bool,
    pub can_play_slow_forward: bool,
    pub can_play_reverse: bool,
    /// Fastest forward rate the item allows.
    pub max_rate: f64,
}

impl Default for RateCapabilities10 {
    fn default() -> Self {
        Self {
            can_play_fast_forward: true,
            can_play_slow_forward: true,
            can_play_reverse: false,
            max_rate: f64::INFINITY,
        }
    }
}

impl RateCapabilities10 {
    pub fn new10() -> Self {
        Self::default()
    }

    /// A live stream: normal speed only.
    pub fn live10() -> Self {
        Self {
            can_play_fast_forward: false,
            can_play_slow_forward: false,
            can_play_reverse: false,
            max_rate: 1.0,
        }
    }
}

/// Why a rate request did not select a rung.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RateRefusal10 {
    /// The request was NaN or infinite.
    NonFinite,
    /// The ladder holds no usable rung.
    EmptyLadder,
}

/// How selection clamped a request to the ladder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RateClamp10 {
    None,
    ToMin,
    ToMax,
}

/// What one rate request resolved to.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RateSelection10 {
    pub requested: f64,
    /// The selected rate: a ladder rung, or 0.0 for
    /// the pause rate. `None` when refused.
    pub selected: Option<f64>,
    pub refusal: Option<RateRefusal10>,
    pub clamp: RateClamp10,
    /// The selected rung differs from the (clamped)
    /// request: the request fell between rungs.
    pub snapped: bool,
    pub preserve_pitch: bool,
    /// Pitch shift the listener hears at the selected
    /// rate, in semitones.
    pub pitch_shift_semitones: f64,
}

impl RateSelection10 {
    pub fn applied10(&self) -> bool {
        self.selected.is_some()
    }

    pub fn is_pause10(&self) -> bool {
        self.selected == Some(0.0)
    }

    pub fn is_reverse10(&self) -> bool {
        self.selected.map_or(false, |rate| rate < 0.0)
    }
}

/// A supported-rates ladder plus the pitch algorithm
/// that renders its rungs.
#[derive(Debug, Clone, PartialEq)]
pub struct RateLadder10 {
    rates: Vec<f64>,
    algorithm: PitchAlgorithm10,
}

fn clean_rates10(rates: &[f64]) -> Vec<f64> {
    let mut cleaned: Vec<f64> = rates
        .iter()
        .copied()
        .filter(|rate| rate.is_finite() && *rate != 0.0)
        .collect();
    cleaned.sort_by(|a, b| a.partial_cmp(b).unwrap());
    cleaned.dedup_by(|a, b| (*a - *b).abs() <= EPSILON10);
    cleaned
}

impl RateLadder10 {
    /// Build a ladder from supported rates. Rates are
    /// sorted and deduplicated; non-finite rates and
    /// 0.0 (the pause rate, never a rung) are dropped.
    pub fn new10(rates: &[f64], algorithm: PitchAlgorithm10) -> Self {
        Self {
            rates: clean_rates10(rates),
            algorithm,
        }
    }

    /// The standard podcast ladder.
    pub fn podcast10() -> Self {
        Self::new10(
            &[0.25, 0.5, 0.75, 1.0, 1.25, 1.5, 1.75, 2.0],
            PitchAlgorithm10::TimeDomain,
        )
    }

    /// The standard video ladder.
    pub fn video10() -> Self {
        Self::new10(&[0.5, 1.0, 1.5, 2.0], PitchAlgorithm10::Spectral)
    }

    pub fn rates10(&self) -> &[f64] {
        &self.rates
    }

    pub fn algorithm10(&self) -> PitchAlgorithm10 {
        self.algorithm
    }

    pub fn preserve_pitch10(&self) -> bool {
        self.algorithm.preserves_pitch10()
    }

    pub fn min_rate10(&self) -> Option<f64> {
        self.rates.first().copied()
    }

    pub fn max_rate10(&self) -> Option<f64> {
        self.rates.last().copied()
    }

    /// The slowest forward rung (the first positive
    /// rate), if the ladder has one.
    pub fn min_forward_rate10(&self) -> Option<f64> {
        self.rates.iter().copied().find(|rate| *rate > 0.0)
    }

    pub fn supports_reverse10(&self) -> bool {
        self.rates.iter().any(|rate| *rate < 0.0)
    }

    pub fn is_supported10(&self, rate: f64) -> bool {
        self.rates.iter().any(|rung| (rung - rate).abs() <= EPSILON10)
    }

    /// The rates a remote rate command advertises:
    /// the ladder itself.
    pub fn supported_rates10(&self) -> Vec<f64> {
        self.rates.clone()
    }

    fn refused(&self, requested: f64, refusal: RateRefusal10) -> RateSelection10 {
        RateSelection10 {
            requested,
            selected: None,
            refusal: Some(refusal),
            clamp: RateClamp10::None,
            snapped: false,
            preserve_pitch: self.preserve_pitch10(),
            pitch_shift_semitones: 0.0,
        }
    }

    fn selected(&self, requested: f64, rate: f64, clamp: RateClamp10) -> RateSelection10 {
        let clamped_request = match clamp {
            RateClamp10::None => requested,
            RateClamp10::ToMin => self.min_rate10().unwrap_or(rate),
            RateClamp10::ToMax => self.max_rate10().unwrap_or(rate),
        };
        RateSelection10 {
            requested,
            selected: Some(rate),
            refusal: None,
            clamp,
            snapped: (rate - clamped_request).abs() > EPSILON10,
            preserve_pitch: self.preserve_pitch10(),
            pitch_shift_semitones: self.algorithm.pitch_shift_semitones10(rate),
        }
    }

    /// Resolve a requested rate: 0 selects pause;
    /// otherwise clamp to the ladder's min/max, then
    /// take the nearest rung. Ties break toward the
    /// rung closer to normal speed (smaller
    /// |log2|rate||), then toward the positive rung,
    /// then the lower one.
    pub fn select10(&self, requested: f64) -> RateSelection10 {
        if !requested.is_finite() {
            return self.refused(requested, RateRefusal10::NonFinite);
        }
        if requested == 0.0 {
            return self.selected(requested, 0.0, RateClamp10::None);
        }
        let (Some(min), Some(max)) = (self.min_rate10(), self.max_rate10()) else {
            return self.refused(requested, RateRefusal10::EmptyLadder);
        };
        let (clamped, clamp) = if requested < min {
            (min, RateClamp10::ToMin)
        } else if requested > max {
            (max, RateClamp10::ToMax)
        } else {
            (requested, RateClamp10::None)
        };
        let mut best = self.rates[0];
        let mut best_distance = (best - clamped).abs();
        for &rung in &self.rates[1..] {
            let distance = (rung - clamped).abs();
            if distance < best_distance - EPSILON10 {
                best = rung;
                best_distance = distance;
            } else if (distance - best_distance).abs() <= EPSILON10 {
                // Tie: prefer the rung nearer normal
                // speed, then positive, then lower.
                let rung_closeness = rung.abs().log2().abs();
                let best_closeness = best.abs().log2().abs();
                if rung_closeness < best_closeness - EPSILON10
                    || ((rung_closeness - best_closeness).abs() <= EPSILON10
                        && rung > 0.0
                        && best < 0.0)
                {
                    best = rung;
                    best_distance = distance;
                }
            }
        }
        self.selected(requested, best, clamp)
    }

    /// The ladder an item's capabilities allow: slow
    /// rungs need slow-forward, fast rungs need
    /// fast-forward and the item's max rate, reverse
    /// rungs need reverse. Normal speed (1.0) is
    /// always present.
    pub fn constrained10(&self, capabilities: &RateCapabilities10) -> RateLadder10 {
        let max_rate = if capabilities.max_rate.is_finite() {
            capabilities.max_rate.max(1.0)
        } else {
            f64::INFINITY
        };
        let mut rates: Vec<f64> = self
            .rates
            .iter()
            .copied()
            .filter(|rate| {
                if *rate < 0.0 {
                    capabilities.can_play_reverse
                } else if *rate < 1.0 - EPSILON10 {
                    capabilities.can_play_slow_forward
                } else if *rate > 1.0 + EPSILON10 {
                    capabilities.can_play_fast_forward && *rate <= max_rate + EPSILON10
                } else {
                    true
                }
            })
            .collect();
        if !rates.iter().any(|rate| (rate - 1.0).abs() <= EPSILON10) {
            rates.push(1.0);
        }
        RateLadder10::new10(&rates, self.algorithm)
    }

    /// The rung above `rate`, or `None` at the top.
    pub fn rung_above10(&self, rate: f64) -> Option<f64> {
        self.rates
            .iter()
            .copied()
            .find(|rung| *rung > rate + EPSILON10)
    }

    /// The rung below `rate`, or `None` at the bottom.
    pub fn rung_below10(&self, rate: f64) -> Option<f64> {
        self.rates
            .iter()
            .copied()
            .rev()
            .find(|rung| *rung < rate - EPSILON10)
    }
}

impl Default for RateLadder10 {
    fn default() -> Self {
        Self::podcast10()
    }
}

/// What one controller advance did.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RateAdvance10 {
    /// The rate in effect during the advance.
    pub rate: f64,
    /// Item seconds moved (negative in reverse).
    pub item_seconds_moved: f64,
    pub item_id_after: Option<u64>,
    pub position_after: f64,
    pub state_after: MPMusicPlaybackState,
}

/// The current rate selection plus its application to
/// clocks, info centers, and players.
#[derive(Debug, Clone)]
pub struct RateController10 {
    ladder: RateLadder10,
    current: RateSelection10,
    history: Vec<RateSelection10>,
}

impl RateController10 {
    /// A controller at normal speed: the ladder's
    /// rung nearest 1.0, selected exactly when the
    /// ladder carries it.
    pub fn new10(ladder: RateLadder10) -> Self {
        let current = ladder.select10(1.0);
        Self {
            ladder,
            current,
            history: Vec::new(),
        }
    }

    pub fn ladder10(&self) -> &RateLadder10 {
        &self.ladder
    }

    /// Replace the ladder (a new item's capabilities)
    /// and re-select the current rate against it.
    pub fn set_ladder10(&mut self, ladder: RateLadder10) -> RateSelection10 {
        self.ladder = ladder;
        let requested = self.current_rate10();
        self.apply_selection(self.ladder.select10(requested))
    }

    pub fn current10(&self) -> RateSelection10 {
        self.current
    }

    /// The rate in effect: the selected rung, or 1.0
    /// when the last request was refused.
    pub fn current_rate10(&self) -> f64 {
        self.current.selected.unwrap_or(1.0)
    }

    pub fn history10(&self) -> &[RateSelection10] {
        &self.history
    }

    fn apply_selection(&mut self, selection: RateSelection10) -> RateSelection10 {
        if selection.applied10() {
            self.current = selection;
        }
        self.history.push(selection);
        selection
    }

    /// Request a rate. Applied selections become
    /// current; refusals leave the current rate
    /// untouched. Every request lands in the history.
    pub fn set_rate10(&mut self, requested: f64) -> RateSelection10 {
        let selection = self.ladder.select10(requested);
        self.apply_selection(selection)
    }

    /// Step one rung up from the current rate; at the
    /// top rung the rate stays and the selection
    /// reports the max clamp.
    pub fn step_up10(&mut self) -> RateSelection10 {
        match self.ladder.rung_above10(self.current_rate10()) {
            Some(rung) => self.set_rate10(rung),
            None => {
                let selection = self.ladder.select10(f64::MAX);
                self.apply_selection(selection)
            }
        }
    }

    /// Step one rung down from the current rate.
    pub fn step_down10(&mut self) -> RateSelection10 {
        match self.ladder.rung_below10(self.current_rate10()) {
            Some(rung) => self.set_rate10(rung),
            None => {
                let selection = self.ladder.select10(f64::MIN);
                self.apply_selection(selection)
            }
        }
    }

    /// Cycle to the next rung, wrapping from the top
    /// back to the slowest rung — the rate button.
    pub fn cycle_next10(&mut self) -> RateSelection10 {
        match self.ladder.rung_above10(self.current_rate10()) {
            Some(rung) => self.set_rate10(rung),
            None => match self.ladder.min_rate10() {
                Some(min) => self.set_rate10(min),
                None => self.set_rate10(1.0),
            },
        }
    }

    /// Apply the current rate to a now-playing clock:
    /// forward rates re-anchor the clock at the
    /// selected rate; pause and reverse hold the
    /// clock's position (the clock interpolates
    /// forward only).
    pub fn apply_to_clock10(&self, clock: &mut NowPlayingClock8, now: f64) {
        let rate = self.current_rate10();
        clock.set_rate8(now, if rate > 0.0 { rate } else { 0.0 });
    }

    /// Publish the current rate and the clock's
    /// elapsed time to the now-playing info center.
    pub fn publish10(
        &self,
        info: &mut MPNowPlayingInfoCenter,
        clock: &NowPlayingClock8,
        now: f64,
    ) {
        info.set_playback_rate(self.current_rate10());
        info.set_elapsed_playback_time(clock.elapsed_at8(now));
    }

    /// Wall-clock seconds until the item ends at the
    /// current forward rate; `None` when paused or in
    /// reverse.
    pub fn remaining_wall_secs10(&self, clock: &NowPlayingClock8, now: f64) -> Option<f64> {
        let rate = self.current_rate10();
        if rate <= 0.0 {
            return None;
        }
        Some(clock.remaining8(now) / rate)
    }

    /// Wall-clock seconds until reverse playback
    /// reaches the item start; `None` unless reversing.
    pub fn reverse_to_start_secs10(&self, clock: &NowPlayingClock8, now: f64) -> Option<f64> {
        let rate = self.current_rate10();
        if rate >= 0.0 {
            return None;
        }
        Some(clock.elapsed_at8(now) / -rate)
    }

    /// Advance the player by `dt` wall-clock seconds
    /// at the current rate. Forward rates scale the
    /// player's own advance (which crosses items and
    /// honors repeat). Reverse rates walk the
    /// position back, crossing into the previous
    /// item's tail, and park paused at the queue
    /// start. Pause rate and a non-playing player
    /// move nothing.
    pub fn advance10(
        &self,
        player: &mut MPMusicPlayerController,
        dt: f64,
    ) -> RateAdvance10 {
        let rate = self.current_rate10();
        let before_id = player.now_playing_item().map(|item| item.id);
        let before_position = player.current_playback_time();
        if dt > 0.0 && player.playback_state() == MPMusicPlaybackState::Playing {
            if rate > 0.0 {
                player.advance(dt * rate);
            } else if rate < 0.0 {
                self.advance_reverse(player, dt * -rate);
            }
        }
        let after_id = player.now_playing_item().map(|item| item.id);
        let after_position = player.current_playback_time();
        let moved = if before_id == after_id {
            after_position - before_position
        } else if rate < 0.0 {
            // Crossed backward: report the item
            // seconds consumed, signed.
            -(dt * -rate)
        } else {
            dt * rate
        };
        RateAdvance10 {
            rate,
            item_seconds_moved: if dt > 0.0 { moved } else { 0.0 },
            item_id_after: after_id,
            position_after: after_position,
            state_after: player.playback_state(),
        }
    }

    fn advance_reverse(&self, player: &mut MPMusicPlayerController, mut seconds: f64) {
        // Bounded loop: each pass either consumes the
        // remainder inside one item or crosses one
        // item boundary.
        for _ in 0..=player.queue().len() {
            let position = player.current_playback_time();
            if seconds <= position {
                let _ = player.seek_to_time(position - seconds);
                return;
            }
            seconds -= position;
            let index_before = player
                .now_playing_item()
                .and_then(|item| player.queue().iter().position(|q| q.id == item.id));
            let _ = player.skip_to_previous_item();
            let index_after = player
                .now_playing_item()
                .and_then(|item| player.queue().iter().position(|q| q.id == item.id));
            if index_after == index_before {
                // No previous item: park at the start
                // and pause, the way reverse playback
                // ends at the queue head.
                let _ = player.seek_to_time(0.0);
                player.pause();
                return;
            }
            if let Some(item) = player.now_playing_item().cloned() {
                let _ = player.seek_to_time(item.duration_secs);
            }
            if seconds <= EPSILON10 {
                return;
            }
        }
        let _ = player.seek_to_time(0.0);
        player.pause();
    }
}

impl Default for RateController10 {
    fn default() -> Self {
        Self::new10(RateLadder10::default())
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
                .map(|(i, d)| MPMediaItem::new(i as u64 + 1, &format!("Song {}", i + 1), "Artist", *d))
                .collect(),
        );
        player
    }

    #[test]
    fn ladder_sorts_dedupes_and_drops_pause() {
        let ladder = RateLadder10::new10(
            &[2.0, 1.0, 0.5, 1.0, 0.0, f64::NAN, f64::INFINITY, 0.5],
            PitchAlgorithm10::TimeDomain,
        );
        assert_eq!(ladder.rates10(), &[0.5, 1.0, 2.0]);
        assert_eq!(ladder.min_rate10(), Some(0.5));
        assert_eq!(ladder.max_rate10(), Some(2.0));
        assert_eq!(ladder.min_forward_rate10(), Some(0.5));
        assert!(!ladder.supports_reverse10());
        assert!(ladder.is_supported10(1.0));
        assert!(!ladder.is_supported10(1.5));
        assert_eq!(ladder.supported_rates10(), vec![0.5, 1.0, 2.0]);
        assert!(ladder.preserve_pitch10());
    }

    #[test]
    fn selection_snaps_to_nearest_and_clamps() {
        let ladder = RateLadder10::podcast10();
        let exact = ladder.select10(1.5);
        assert_eq!(exact.selected, Some(1.5));
        assert!(!exact.snapped);
        assert_eq!(exact.clamp, RateClamp10::None);

        let snapped = ladder.select10(1.3);
        assert_eq!(snapped.selected, Some(1.25));
        assert!(snapped.snapped);

        let snapped_up = ladder.select10(1.4);
        assert_eq!(snapped_up.selected, Some(1.5));

        let clamped_high = ladder.select10(4.0);
        assert_eq!(clamped_high.selected, Some(2.0));
        assert_eq!(clamped_high.clamp, RateClamp10::ToMax);
        assert!(!clamped_high.snapped);

        let clamped_low = ladder.select10(0.1);
        assert_eq!(clamped_low.selected, Some(0.25));
        assert_eq!(clamped_low.clamp, RateClamp10::ToMin);

        // 0 is the pause rate, not a clamp to the
        // slowest rung.
        let pause = ladder.select10(0.0);
        assert_eq!(pause.selected, Some(0.0));
        assert!(pause.is_pause10());
        assert_eq!(pause.clamp, RateClamp10::None);
    }

    #[test]
    fn selection_ties_break_toward_normal_speed() {
        // 1.25 is equidistant from 1.0 and 1.5; the
        // rung nearer normal speed (1.0) wins.
        let ladder = RateLadder10::new10(&[1.0, 1.5], PitchAlgorithm10::TimeDomain);
        assert_eq!(ladder.select10(1.25).selected, Some(1.0));
        // 0.75 is equidistant from 0.5 and 1.0; 1.0 is
        // nearer normal speed in log terms? |log2 0.5|
        // is 1, |log2 1.0| is 0, so 1.0 wins.
        let ladder = RateLadder10::new10(&[0.5, 1.0], PitchAlgorithm10::TimeDomain);
        assert_eq!(ladder.select10(0.75).selected, Some(1.0));
    }

    #[test]
    fn non_finite_and_empty_ladder_refuse() {
        let ladder = RateLadder10::podcast10();
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let selection = ladder.select10(bad);
            assert_eq!(selection.selected, None);
            assert_eq!(selection.refusal, Some(RateRefusal10::NonFinite));
            assert!(!selection.applied10());
        }
        let empty = RateLadder10::new10(&[0.0, f64::NAN], PitchAlgorithm10::TimeDomain);
        assert_eq!(empty.rates10().len(), 0);
        let selection = empty.select10(1.0);
        assert_eq!(selection.refusal, Some(RateRefusal10::EmptyLadder));
        // Pause still selects on an empty ladder.
        assert_eq!(empty.select10(0.0).selected, Some(0.0));
    }

    #[test]
    fn pitch_preservation_and_varispeed_shift() {
        let preserved = RateLadder10::podcast10();
        let selection = preserved.select10(2.0);
        assert!(selection.preserve_pitch);
        assert_eq!(selection.pitch_shift_semitones, 0.0);

        let varispeed = RateLadder10::new10(&[0.5, 1.0, 2.0], PitchAlgorithm10::Varispeed);
        assert!(!varispeed.preserve_pitch10());
        assert_eq!(varispeed.select10(2.0).pitch_shift_semitones, 12.0);
        assert_eq!(varispeed.select10(0.5).pitch_shift_semitones, -12.0);
        assert_eq!(varispeed.select10(1.0).pitch_shift_semitones, 0.0);
        let spectral = RateLadder10::video10();
        assert!(spectral.preserve_pitch10());
        assert_eq!(spectral.select10(2.0).pitch_shift_semitones, 0.0);
    }

    #[test]
    fn reverse_rungs_select_and_report() {
        let ladder = RateLadder10::new10(
            &[-2.0, -1.0, 0.5, 1.0, 2.0],
            PitchAlgorithm10::TimeDomain,
        );
        assert!(ladder.supports_reverse10());
        assert_eq!(ladder.min_rate10(), Some(-2.0));
        assert_eq!(ladder.min_forward_rate10(), Some(0.5));
        let reverse = ladder.select10(-1.4);
        assert_eq!(reverse.selected, Some(-1.0));
        assert!(reverse.is_reverse10());
        let clamped = ladder.select10(-8.0);
        assert_eq!(clamped.selected, Some(-2.0));
        assert_eq!(clamped.clamp, RateClamp10::ToMin);
        // Reverse has no pitch shift even under
        // varispeed.
        let varispeed = RateLadder10::new10(&[-1.0, 1.0], PitchAlgorithm10::Varispeed);
        assert_eq!(varispeed.select10(-1.0).pitch_shift_semitones, 0.0);
    }

    #[test]
    fn capabilities_constrain_the_ladder() {
        let ladder = RateLadder10::new10(
            &[-2.0, -1.0, 0.25, 0.5, 1.0, 1.5, 2.0, 4.0],
            PitchAlgorithm10::TimeDomain,
        );
        // Default capabilities: no reverse, everything
        // else allowed.
        let constrained = ladder.constrained10(&RateCapabilities10::default());
        assert_eq!(constrained.rates10(), &[0.25, 0.5, 1.0, 1.5, 2.0, 4.0]);
        assert!(!constrained.supports_reverse10());

        // Live: normal speed only.
        let live = ladder.constrained10(&RateCapabilities10::live10());
        assert_eq!(live.rates10(), &[1.0]);
        assert_eq!(live.select10(2.0).selected, Some(1.0));
        assert_eq!(live.select10(2.0).clamp, RateClamp10::ToMax);

        // Max rate caps fast rungs; reverse allowed.
        let capped = ladder.constrained10(&RateCapabilities10 {
            can_play_fast_forward: true,
            can_play_slow_forward: false,
            can_play_reverse: true,
            max_rate: 2.0,
        });
        assert_eq!(capped.rates10(), &[-2.0, -1.0, 1.0, 1.5, 2.0]);

        // 1.0 is inserted when the source ladder lacks
        // it and capabilities would drop everything.
        let sparse = RateLadder10::new10(&[0.5, 2.0], PitchAlgorithm10::TimeDomain);
        let live = sparse.constrained10(&RateCapabilities10::live10());
        assert_eq!(live.rates10(), &[1.0]);
    }

    #[test]
    fn controller_steps_cycles_and_remembers_refusals() {
        let mut controller = RateController10::new10(RateLadder10::podcast10());
        assert_eq!(controller.current_rate10(), 1.0);
        assert_eq!(controller.step_up10().selected, Some(1.25));
        assert_eq!(controller.step_up10().selected, Some(1.5));
        assert_eq!(controller.step_down10().selected, Some(1.25));
        assert_eq!(controller.cycle_next10().selected, Some(1.5));
        controller.set_rate10(2.0);
        // Step up at the top stays, reporting the clamp.
        let top = controller.step_up10();
        assert_eq!(top.selected, Some(2.0));
        assert_eq!(top.clamp, RateClamp10::ToMax);
        // Cycle wraps to the slowest rung.
        assert_eq!(controller.cycle_next10().selected, Some(0.25));
        let bottom = controller.step_down10();
        assert_eq!(bottom.selected, Some(0.25));
        assert_eq!(bottom.clamp, RateClamp10::ToMin);

        // A refused request leaves the rate untouched
        // but lands in the history.
        let history_before = controller.history10().len();
        let refused = controller.set_rate10(f64::NAN);
        assert!(!refused.applied10());
        assert_eq!(controller.current_rate10(), 0.25);
        assert_eq!(controller.history10().len(), history_before + 1);
    }

    #[test]
    fn controller_applies_to_clock_info_and_remaining_math() {
        let mut controller = RateController10::new10(RateLadder10::podcast10());
        controller.set_rate10(1.5);
        let mut clock = NowPlayingClock8::new8(7, 180.0, 30.0, 100.0, 1.0);
        controller.apply_to_clock10(&mut clock, 100.0);
        assert_eq!(clock.rate8(), 1.5);
        assert_eq!(clock.elapsed_at8(110.0), 45.0);
        // 135 item seconds remain; at 1.5x that is 90
        // wall seconds.
        assert_eq!(controller.remaining_wall_secs10(&clock, 110.0), Some(90.0));
        assert_eq!(controller.reverse_to_start_secs10(&clock, 110.0), None);

        let mut info = MPNowPlayingInfoCenter::default_center();
        controller.publish10(&mut info, &clock, 110.0);
        assert_eq!(info.playback_rate(), Some(1.5));
        assert_eq!(info.elapsed_playback_time(), Some(45.0));

        // Pause rate holds the clock.
        controller.set_rate10(0.0);
        controller.apply_to_clock10(&mut clock, 110.0);
        assert_eq!(clock.rate8(), 0.0);
        assert_eq!(clock.elapsed_at8(500.0), 45.0);
        assert_eq!(controller.remaining_wall_secs10(&clock, 110.0), None);
    }

    #[test]
    fn advance_scales_forward_and_crosses_items() {
        let mut player = player_with(&[100.0, 100.0]);
        player.play().unwrap();
        let mut controller = RateController10::new10(RateLadder10::podcast10());
        controller.set_rate10(2.0);
        let advance = controller.advance10(&mut player, 10.0);
        assert_eq!(advance.item_seconds_moved, 20.0);
        assert_eq!(player.current_playback_time(), 20.0);
        // 45 wall seconds at 2x: 90 item seconds,
        // crossing into the second item at 10 s.
        let advance = controller.advance10(&mut player, 45.0);
        assert_eq!(advance.item_id_after, Some(2));
        assert_eq!(player.current_playback_time(), 10.0);
        assert_eq!(advance.state_after, MPMusicPlaybackState::Playing);

        // Half speed moves half as far.
        controller.set_rate10(0.5);
        controller.advance10(&mut player, 10.0);
        assert_eq!(player.current_playback_time(), 15.0);

        // Pause rate and a paused player move nothing.
        controller.set_rate10(0.0);
        let advance = controller.advance10(&mut player, 10.0);
        assert_eq!(advance.item_seconds_moved, 0.0);
        assert_eq!(player.current_playback_time(), 15.0);
        controller.set_rate10(2.0);
        player.pause();
        controller.advance10(&mut player, 10.0);
        assert_eq!(player.current_playback_time(), 15.0);
    }

    #[test]
    fn reverse_advance_walks_back_across_items() {
        let ladder = RateLadder10::new10(&[-2.0, -1.0, 1.0], PitchAlgorithm10::TimeDomain);
        let mut controller = RateController10::new10(ladder);
        controller.set_rate10(-1.0);
        let mut player = player_with(&[100.0, 100.0]);
        player.play().unwrap();
        player.skip_to_next_item().unwrap();
        player.seek_to_time(30.0).unwrap();

        // 10 wall seconds at -1x: back to 20 s.
        let advance = controller.advance10(&mut player, 10.0);
        assert_eq!(advance.item_seconds_moved, -10.0);
        assert_eq!(player.current_playback_time(), 20.0);

        // 50 more: crosses into item 1, landing at
        // 100 - 30 = 70 s.
        let advance = controller.advance10(&mut player, 50.0);
        assert_eq!(advance.item_id_after, Some(1));
        assert_eq!(player.current_playback_time(), 70.0);
        assert_eq!(advance.state_after, MPMusicPlaybackState::Playing);

        // Reverse to the queue start parks paused at 0.
        let advance = controller.advance10(&mut player, 100.0);
        assert_eq!(advance.item_id_after, Some(1));
        assert_eq!(player.current_playback_time(), 0.0);
        assert_eq!(advance.state_after, MPMusicPlaybackState::Paused);

        // Reverse math through the clock.
        let clock = NowPlayingClock8::new8(1, 100.0, 70.0, 0.0, 1.0);
        assert_eq!(controller.reverse_to_start_secs10(&clock, 0.0), Some(70.0));
        assert_eq!(controller.remaining_wall_secs10(&clock, 0.0), None);
    }

    #[test]
    fn set_ladder_reselects_the_current_rate() {
        let mut controller = RateController10::new10(RateLadder10::podcast10());
        controller.set_rate10(1.75);
        // A live item constrains the ladder to 1.0;
        // the current rate re-selects against it.
        let live = controller
            .ladder10()
            .constrained10(&RateCapabilities10::live10());
        let selection = controller.set_ladder10(live);
        assert_eq!(selection.selected, Some(1.0));
        assert_eq!(selection.clamp, RateClamp10::ToMax);
        assert_eq!(controller.current_rate10(), 1.0);
        assert_eq!(controller.ladder10().rates10(), &[1.0]);
    }
}
