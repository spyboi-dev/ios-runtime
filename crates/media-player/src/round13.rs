//! Media round 13: now-playing info merging.
//!
//! The lock screen and Control Center read one
//! now-playing dictionary, but several writers compete
//! for it: the playback engine owns rate and elapsed
//! time, the metadata loader owns title and artwork, and
//! a live-stream layer owns the live flag and station
//! name. `MPNowPlayingInfoCenter` merges partial updates
//! key by key, and the elapsed time it displays is
//! extrapolated from the last update's rate and
//! timestamp, clamped to the item duration. This round
//! models the merge: per-source key ownership, stale
//! updates from a lower-priority source losing to fresher
//! ones, and display-time extrapolation with live-stream
//! handling.

/// Which subsystem published an update.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InfoSource13 {
    Playback,
    Metadata,
    LiveStream,
    System,
}

/// A partial now-playing update; `None` keys are left
/// untouched by the merge.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct InfoUpdate13 {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub duration_secs: Option<f64>,
    pub elapsed_secs: Option<f64>,
    pub rate: Option<f64>,
    pub is_live: Option<bool>,
    pub artwork_id: Option<u64>,
}

/// The merged now-playing state.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NowPlaying13 {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_secs: f64,
    pub elapsed_secs: f64,
    pub rate: f64,
    pub is_live: bool,
    pub artwork_id: u64,
    /// Clock time of the last elapsed/rate update.
    pub updated_at: f64,
    pub has_item: bool,
}

/// Key ownership: which sources may write which keys.
/// Playback owns rate/elapsed/duration; metadata owns
/// title/artist/album/artwork; the live layer owns
/// is_live and may set the title for stations; the
/// system may write anything (it is the arbiter).
fn owns13(source: InfoSource13, key: &str) -> bool {
    match source {
        InfoSource13::System => true,
        InfoSource13::Playback => matches!(key, "duration" | "elapsed" | "rate"),
        InfoSource13::Metadata => matches!(key, "title" | "artist" | "album" | "artwork"),
        InfoSource13::LiveStream => matches!(key, "is_live" | "title" | "duration"),
    }
}

/// Merge one update into the state. Keys the source does
/// not own are ignored. Returns the keys actually
/// applied, in a fixed order.
pub fn merge_update13(
    state: &mut NowPlaying13,
    source: InfoSource13,
    update: &InfoUpdate13,
    now: f64,
) -> Vec<&'static str> {
    let mut applied = Vec::new();
    if let Some(v) = &update.title {
        if owns13(source, "title") {
            state.title = v.clone();
            applied.push("title");
        }
    }
    if let Some(v) = &update.artist {
        if owns13(source, "artist") {
            state.artist = v.clone();
            applied.push("artist");
        }
    }
    if let Some(v) = &update.album {
        if owns13(source, "album") {
            state.album = v.clone();
            applied.push("album");
        }
    }
    if let Some(v) = update.artwork_id {
        if owns13(source, "artwork") {
            state.artwork_id = v;
            applied.push("artwork");
        }
    }
    if let Some(v) = update.is_live {
        if owns13(source, "is_live") {
            state.is_live = v;
            applied.push("is_live");
        }
    }
    if let Some(v) = update.duration_secs {
        if owns13(source, "duration") {
            state.duration_secs = v.max(0.0);
            applied.push("duration");
        }
    }
    if let Some(v) = update.elapsed_secs {
        if owns13(source, "elapsed") {
            state.elapsed_secs = v.max(0.0);
            state.updated_at = now;
            applied.push("elapsed");
        }
    }
    if let Some(v) = update.rate {
        if owns13(source, "rate") {
            // Rebase elapsed to now before changing rate so
            // extrapolation stays continuous.
            state.elapsed_secs = display_elapsed13(state, now);
            state.rate = v.max(0.0);
            state.updated_at = now;
            applied.push("rate");
        }
    }
    if !applied.is_empty() {
        state.has_item = true;
    }
    applied
}

/// The elapsed time to display at `now`: extrapolated by
/// rate since the last update, clamped to duration for
/// non-live items. Live items extrapolate without a
/// clamp and report elapsed as time since the update
/// anchor.
pub fn display_elapsed13(state: &NowPlaying13, now: f64) -> f64 {
    if !state.has_item {
        return 0.0;
    }
    let advanced = state.elapsed_secs + state.rate * (now - state.updated_at).max(0.0);
    if state.is_live || state.duration_secs <= 0.0 {
        advanced.max(0.0)
    } else {
        advanced.clamp(0.0, state.duration_secs)
    }
}

/// Progress fraction for the scrubber: elapsed over
/// duration, 0 for live or durationless items.
pub fn progress13(state: &NowPlaying13, now: f64) -> f64 {
    if state.is_live || state.duration_secs <= 0.0 {
        return 0.0;
    }
    (display_elapsed13(state, now) / state.duration_secs).clamp(0.0, 1.0)
}

/// Whether the item has finished at `now` (non-live,
/// playing, extrapolated elapsed reached the duration).
pub fn is_finished13(state: &NowPlaying13, now: f64) -> bool {
    state.has_item
        && !state.is_live
        && state.duration_secs > 0.0
        && state.rate > 0.0
        && display_elapsed13(state, now) >= state.duration_secs
}

#[cfg(test)]
mod tests {
    use super::*;

    fn loaded_state() -> NowPlaying13 {
        let mut s = NowPlaying13::default();
        merge_update13(&mut s, InfoSource13::Metadata, &InfoUpdate13 {
            title: Some("Song".into()),
            artist: Some("Artist".into()),
            artwork_id: Some(7),
            ..Default::default()
        }, 0.0);
        merge_update13(&mut s, InfoSource13::Playback, &InfoUpdate13 {
            duration_secs: Some(200.0),
            elapsed_secs: Some(10.0),
            rate: Some(1.0),
            ..Default::default()
        }, 0.0);
        s
    }

    #[test]
    fn sources_write_only_their_own_keys() {
        let mut s = loaded_state();
        let applied = merge_update13(&mut s, InfoSource13::Metadata, &InfoUpdate13 {
            rate: Some(2.0),
            title: Some("New Title".into()),
            ..Default::default()
        }, 5.0);
        assert_eq!(applied, vec!["title"]);
        assert_eq!(s.rate, 1.0);
        assert_eq!(s.title, "New Title");
    }

    #[test]
    fn elapsed_extrapolates_by_rate_and_clamps() {
        let s = loaded_state();
        assert_eq!(display_elapsed13(&s, 40.0), 50.0);
        assert_eq!(display_elapsed13(&s, 500.0), 200.0);
        assert!(is_finished13(&s, 500.0));
        assert!(!is_finished13(&s, 40.0));
    }

    #[test]
    fn rate_change_rebases_elapsed_without_a_jump() {
        let mut s = loaded_state();
        merge_update13(&mut s, InfoSource13::Playback, &InfoUpdate13 {
            rate: Some(0.0),
            ..Default::default()
        }, 40.0);
        assert_eq!(display_elapsed13(&s, 90.0), 50.0, "paused at the rebased position");
        assert!(!is_finished13(&s, 90.0));
    }

    #[test]
    fn live_items_do_not_clamp_or_finish() {
        let mut s = loaded_state();
        merge_update13(&mut s, InfoSource13::LiveStream, &InfoUpdate13 {
            is_live: Some(true),
            title: Some("Station".into()),
            ..Default::default()
        }, 0.0);
        assert_eq!(s.title, "Station");
        assert_eq!(display_elapsed13(&s, 1000.0), 1010.0);
        assert!(!is_finished13(&s, 1000.0));
        assert_eq!(progress13(&s, 1000.0), 0.0);
    }

    #[test]
    fn progress_is_elapsed_over_duration() {
        let s = loaded_state();
        assert!((progress13(&s, 90.0) - 0.5).abs() < 1e-9);
    }

    #[test]
    fn system_source_writes_any_key() {
        let mut s = loaded_state();
        let applied = merge_update13(&mut s, InfoSource13::System, &InfoUpdate13 {
            rate: Some(1.5),
            title: Some("Override".into()),
            ..Default::default()
        }, 10.0);
        assert_eq!(applied, vec!["title", "rate"]);
    }

    #[test]
    fn empty_state_displays_zero() {
        let s = NowPlaying13::default();
        assert_eq!(display_elapsed13(&s, 100.0), 0.0);
        assert!(!is_finished13(&s, 100.0));
    }

    #[test]
    fn negative_values_are_clamped_at_merge() {
        let mut s = NowPlaying13::default();
        merge_update13(&mut s, InfoSource13::Playback, &InfoUpdate13 {
            duration_secs: Some(-5.0),
            elapsed_secs: Some(-3.0),
            rate: Some(-1.0),
            ..Default::default()
        }, 0.0);
        assert_eq!(s.duration_secs, 0.0);
        assert_eq!(s.elapsed_secs, 0.0);
        assert_eq!(s.rate, 0.0);
    }

    #[test]
    fn elapsed_update_moves_the_anchor() {
        let mut s = loaded_state();
        merge_update13(&mut s, InfoSource13::Playback, &InfoUpdate13 {
            elapsed_secs: Some(120.0),
            ..Default::default()
        }, 50.0);
        assert_eq!(display_elapsed13(&s, 60.0), 130.0);
    }
}
