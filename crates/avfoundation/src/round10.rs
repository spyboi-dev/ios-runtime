//! Round 10: player-item track selection by language
//! criteria, HLS interstitial scheduling, audio unit graph
//! rendering order, and video composition instruction
//! sequencing.

use std::collections::{HashMap, HashSet};
use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum Round10Error {
    InvalidTrack(String),
    InvalidInterstitial(String),
    InvalidGraph(String),
    InvalidComposition(String),
}

impl fmt::Display for Round10Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Round10Error::InvalidTrack(m) => write!(f, "invalid track selection: {m}"),
            Round10Error::InvalidInterstitial(m) => {
                write!(f, "invalid interstitial: {m}")
            }
            Round10Error::InvalidGraph(m) => write!(f, "invalid audio graph: {m}"),
            Round10Error::InvalidComposition(m) => {
                write!(f, "invalid video composition: {m}")
            }
        }
    }
}

impl std::error::Error for Round10Error {}

pub type Round10Result<T> = Result<T, Round10Error>;

fn err_track(msg: &str) -> Round10Error {
    Round10Error::InvalidTrack(msg.to_string())
}

fn err_inter(msg: &str) -> Round10Error {
    Round10Error::InvalidInterstitial(msg.to_string())
}

fn err_graph(msg: &str) -> Round10Error {
    Round10Error::InvalidGraph(msg.to_string())
}

fn err_comp(msg: &str) -> Round10Error {
    Round10Error::InvalidComposition(msg.to_string())
}

// ---------------------------------------------------------------------
// Track selection by language criteria
// ---------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackKind10 {
    Audio,
    Subtitle,
    Video,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MediaTrack10 {
    pub id: u32,
    pub kind: TrackKind10,
    /// BCP 47 tag, e.g. "en", "en-US", "hi-IN".
    pub language: Option<String>,
    pub characteristics: Vec<String>,
    pub channels: u32,
    pub bitrate: u32,
    pub is_default: bool,
    pub enabled: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubtitleMode10 {
    Off,
    Auto,
    On,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TrackPrefs10 {
    pub preferred_languages: Vec<String>,
    pub subtitle_mode: SubtitleMode10,
    pub wants_accessibility: bool,
    pub max_channels: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TrackSelection10 {
    pub audio: Option<u32>,
    pub subtitle: Option<u32>,
    pub reasons: Vec<String>,
}

fn lang_primary10(tag: &str) -> String {
    tag.split('-').next().unwrap_or("").to_ascii_lowercase()
}

/// Score a track language against the preference list:
/// exact tag beats primary-subtag match beats no match;
/// earlier preferences beat later ones.
fn language_score10(track_lang: Option<&str>, prefs: &[String]) -> Option<(usize, bool)> {
    let lang = track_lang?;
    let lang_l = lang.to_ascii_lowercase();
    for (i, pref) in prefs.iter().enumerate() {
        if lang_l == pref.to_ascii_lowercase() {
            return Some((i, true));
        }
    }
    let primary = lang_primary10(lang);
    for (i, pref) in prefs.iter().enumerate() {
        if primary == lang_primary10(pref) {
            return Some((i, false));
        }
    }
    None
}

fn pick_best10<'a>(
    tracks: &[&'a MediaTrack10],
    prefs: &TrackPrefs10,
    accessibility_characteristic: &str,
) -> Option<&'a MediaTrack10> {
    let mut best: Option<(&MediaTrack10, (i64, i64, i64))> = None;
    for t in tracks {
        let (pref_idx, exact) = match language_score10(t.language.as_deref(), &prefs.preferred_languages) {
            Some((i, exact)) => (i as i64, exact),
            None => (1000, false),
        };
        let mut score = (
            -pref_idx * 10 - if exact { 0 } else { 1 },
            0i64,
            0i64,
        );
        if prefs.wants_accessibility
            && t.characteristics.iter().any(|c| c == accessibility_characteristic)
        {
            score.1 += 5;
        }
        if t.is_default {
            score.2 += 1;
        }
        match best {
            Some((_, s)) if s >= score => {}
            _ => best = Some((t, score)),
        }
    }
    best.map(|(t, _)| t)
}

/// Select audio and subtitle tracks the way AVPlayerItem
/// does: language preferences with BCP 47 fallback, channel
/// caps on audio, accessibility characteristics when asked,
/// and subtitles under Off/Auto/On (Auto shows subtitles
/// when the audio language is not a preferred language, or
/// a forced-subtitle track exists).
pub fn select_tracks10(
    tracks: &[MediaTrack10],
    prefs: &TrackPrefs10,
) -> Round10Result<TrackSelection10> {
    let enabled: Vec<&MediaTrack10> = tracks.iter().filter(|t| t.enabled).collect();
    let mut reasons = Vec::new();

    let audio_candidates: Vec<&MediaTrack10> = enabled
        .iter()
        .filter(|t| t.kind == TrackKind10::Audio)
        .copied()
        .collect();
    if audio_candidates.is_empty() {
        return Err(err_track("no enabled audio track"));
    }
    let within_cap: Vec<&MediaTrack10> = audio_candidates
        .iter()
        .filter(|t| prefs.max_channels == 0 || t.channels <= prefs.max_channels)
        .copied()
        .collect();
    let audio_pool = if within_cap.is_empty() {
        reasons.push("channel cap excludes every audio track; cap ignored".to_string());
        &audio_candidates
    } else {
        &within_cap
    };
    let audio = pick_best10(audio_pool, prefs, "describes-video").unwrap();
    reasons.push(format!(
        "audio {} ({})",
        audio.id,
        audio.language.as_deref().unwrap_or("und")
    ));

    let subtitle_candidates: Vec<&MediaTrack10> = enabled
        .iter()
        .filter(|t| t.kind == TrackKind10::Subtitle)
        .copied()
        .collect();
    let audio_preferred =
        language_score10(audio.language.as_deref(), &prefs.preferred_languages).is_some();
    let forced = subtitle_candidates
        .iter()
        .find(|t| t.characteristics.iter().any(|c| c == "forced-subtitle"));
    let subtitle = match prefs.subtitle_mode {
        SubtitleMode10::Off => {
            reasons.push("subtitles off".to_string());
            None
        }
        SubtitleMode10::On => {
            let pick = pick_best10(&subtitle_candidates, prefs, "transcribes-spoken-dialog");
            reasons.push("subtitles on".to_string());
            pick.map(|t| t.id)
        }
        SubtitleMode10::Auto => {
            if let Some(f) = forced {
                reasons.push("forced-subtitle track shown under Auto".to_string());
                Some(f.id)
            } else if !audio_preferred {
                reasons.push("audio language not preferred; subtitles shown".to_string());
                pick_best10(&subtitle_candidates, prefs, "transcribes-spoken-dialog")
                    .map(|t| t.id)
            } else {
                reasons.push("audio language preferred; subtitles hidden".to_string());
                None
            }
        }
    };

    Ok(TrackSelection10 { audio: Some(audio.id), subtitle, reasons })
}

// ---------------------------------------------------------------------
// HLS interstitial scheduling
// ---------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct Interstitial10 {
    pub id: String,
    pub start: f64,
    pub duration: f64,
    pub asset_uri: Option<String>,
    pub resume_offset: f64,
    pub playout_limit: Option<f64>,
    pub restrict: Vec<String>,
    pub snap: Vec<String>,
}

fn parse_attrs10(text: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let mut rest = text;
    while let Some(eq) = rest.find('=') {
        let key = rest[..eq].trim().trim_start_matches(',').trim().to_string();
        let after = &rest[eq + 1..];
        let (value, consumed) = if let Some(stripped) = after.strip_prefix('"') {
            match stripped.find('"') {
                Some(end) => (stripped[..end].to_string(), end + 2),
                None => (stripped.to_string(), after.len()),
            }
        } else {
            let end = after.find(',').unwrap_or(after.len());
            (after[..end].trim().to_string(), end)
        };
        if !key.is_empty() {
            out.insert(key, value);
        }
        rest = &after[consumed.min(after.len())..];
        if rest.is_empty() {
            break;
        }
    }
    out
}

/// Parse EXT-X-DATERANGE interstitial entries from a media
/// playlist. Non-interstitial date ranges are ignored;
/// interstitials without an asset URI or list, with a
/// negative duration, or with duplicate ids are errors.
pub fn parse_interstitials10(playlist: &str) -> Round10Result<Vec<Interstitial10>> {
    let mut out: Vec<Interstitial10> = Vec::new();
    for line in playlist.lines() {
        let line = line.trim();
        let Some(rest) = line.strip_prefix("#EXT-X-DATERANGE:") else {
            continue;
        };
        let attrs = parse_attrs10(rest);
        if attrs.get("CLASS").map(|c| c.as_str()) != Some("com.apple.hls.interstitial") {
            continue;
        }
        let id = attrs
            .get("ID")
            .cloned()
            .ok_or_else(|| err_inter("interstitial without an ID"))?;
        if out.iter().any(|i: &Interstitial10| i.id == id) {
            return Err(err_inter("duplicate interstitial ID"));
        }
        let start: f64 = attrs
            .get("START-DATE")
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| err_inter("interstitial without a numeric START-DATE"))?;
        let duration: f64 = attrs
            .get("DURATION")
            .and_then(|s| s.parse().ok())
            .unwrap_or(0.0);
        if duration < 0.0 {
            return Err(err_inter("interstitial with a negative duration"));
        }
        let asset_uri = attrs.get("X-ASSET-URI").cloned().or_else(|| attrs.get("X-ASSET-LIST").cloned());
        if asset_uri.is_none() {
            return Err(err_inter("interstitial without X-ASSET-URI or X-ASSET-LIST"));
        }
        let resume_offset: f64 = attrs
            .get("X-RESUME-OFFSET")
            .and_then(|s| s.parse().ok())
            .unwrap_or(0.0);
        if resume_offset < 0.0 || (duration > 0.0 && resume_offset > duration) {
            return Err(err_inter("resume offset outside the interstitial"));
        }
        let playout_limit = attrs.get("X-PLAYOUT-LIMIT").and_then(|s| s.parse().ok());
        if let Some(limit) = playout_limit {
            if limit <= 0.0 {
                return Err(err_inter("playout limit must be positive"));
            }
        }
        let split = |key: &str| -> Vec<String> {
            attrs
                .get(key)
                .map(|v| v.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect())
                .unwrap_or_default()
        };
        out.push(Interstitial10 {
            id,
            start,
            duration,
            asset_uri,
            resume_offset,
            playout_limit,
            restrict: split("X-RESTRICT"),
            snap: split("X-SNAP"),
        });
    }
    out.sort_by(|a, b| a.start.partial_cmp(&b.start).unwrap_or(std::cmp::Ordering::Equal));
    Ok(out)
}

#[derive(Debug, Clone, PartialEq)]
pub enum InterstitialAction10 {
    Play { id: String, resume_at: f64, play_for: f64 },
    SkipPlayed { id: String },
    None,
}

/// Decides interstitial playback against a primary timeline.
/// An interstitial triggers when playback reaches its start;
/// played interstitials never replay; a seek landing inside
/// an interstitial snaps per X-SNAP (OUT snaps to the end,
/// IN snaps to the start and plays); X-PLAYOUT-LIMIT caps
/// how much of the interstitial plays.
#[derive(Debug)]
pub struct InterstitialScheduler10 {
    items: Vec<Interstitial10>,
    played: HashSet<String>,
}

impl InterstitialScheduler10 {
    pub fn new10(items: Vec<Interstitial10>) -> Self {
        InterstitialScheduler10 { items, played: HashSet::new() }
    }

    fn play_for10(item: &Interstitial10) -> f64 {
        let full = (item.duration - item.resume_offset).max(0.0);
        match item.playout_limit {
            Some(limit) => full.min(limit),
            None => full,
        }
    }

    /// Called as the primary playhead advances to `now`
    /// (seconds on the primary timeline).
    pub fn advance10(&mut self, now: f64) -> InterstitialAction10 {
        for item in &self.items {
            if now >= item.start && now < item.start + item.duration.max(0.001) {
                if self.played.contains(&item.id) {
                    return InterstitialAction10::SkipPlayed { id: item.id.clone() };
                }
                self.played.insert(item.id.clone());
                return InterstitialAction10::Play {
                    id: item.id.clone(),
                    resume_at: item.resume_offset,
                    play_for: Self::play_for10(item),
                };
            }
        }
        InterstitialAction10::None
    }

    /// Called on a seek to `target`. Returns the corrected
    /// seek target plus any interstitial action: OUT snap
    /// jumps past the interstitial, IN snap jumps to its
    /// start and plays it, no snap plays from the landing
    /// point inside it.
    pub fn seek10(&mut self, target: f64) -> (f64, InterstitialAction10) {
        for item in &self.items {
            if target >= item.start && target < item.start + item.duration {
                if self.played.contains(&item.id) {
                    return (target, InterstitialAction10::SkipPlayed { id: item.id.clone() });
                }
                if item.snap.iter().any(|s| s == "OUT") {
                    self.played.insert(item.id.clone());
                    return (item.start + item.duration, InterstitialAction10::None);
                }
                self.played.insert(item.id.clone());
                if item.snap.iter().any(|s| s == "IN") {
                    return (
                        item.start,
                        InterstitialAction10::Play {
                            id: item.id.clone(),
                            resume_at: item.resume_offset,
                            play_for: Self::play_for10(item),
                        },
                    );
                }
                let inside = target - item.start;
                return (
                    target,
                    InterstitialAction10::Play {
                        id: item.id.clone(),
                        resume_at: inside.max(item.resume_offset),
                        play_for: Self::play_for10(item),
                    },
                );
            }
        }
        (target, InterstitialAction10::None)
    }

    pub fn played_count10(&self) -> usize {
        self.played.len()
    }
}

// ---------------------------------------------------------------------
// Audio unit graph rendering order
// ---------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioNodeKind10 {
    Source,
    Mixer,
    Effect,
    Output,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AudioNode10 {
    pub id: u32,
    pub kind: AudioNodeKind10,
    pub sample_rate: u32,
    pub channels: u32,
    pub max_inputs: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RenderPlan10 {
    /// Node ids in render order (sources first, output last).
    pub order: Vec<u32>,
    /// Format conversions needed on edges, as (from, to).
    pub conversions: Vec<(u32, u32)>,
    /// Nodes whose inputs are unconnected and render silence.
    pub silent_inputs: Vec<u32>,
}

/// Compute the pull-model render order for an audio graph:
/// topological order from sources to the single output.
/// Cycles are refused with one cycle named; format
/// mismatches on an edge count as conversions; a node with
/// fewer connected inputs than its maximum renders the
/// missing inputs as silence (reported, not an error).
pub fn render_order10(
    nodes: &[AudioNode10],
    edges: &[(u32, u32)],
) -> Round10Result<RenderPlan10> {
    let by_id: HashMap<u32, &AudioNode10> = nodes.iter().map(|n| (n.id, n)).collect();
    if by_id.len() != nodes.len() {
        return Err(err_graph("duplicate node id"));
    }
    let outputs: Vec<&AudioNode10> =
        nodes.iter().filter(|n| n.kind == AudioNodeKind10::Output).collect();
    if outputs.len() != 1 {
        return Err(err_graph("graph must have exactly one output node"));
    }
    let mut inputs: HashMap<u32, Vec<u32>> = HashMap::new();
    let mut consumers: HashMap<u32, Vec<u32>> = HashMap::new();
    let mut conversions = Vec::new();
    for (from, to) in edges {
        let f = by_id.get(from).ok_or_else(|| err_graph("edge from an unknown node"))?;
        let t = by_id.get(to).ok_or_else(|| err_graph("edge to an unknown node"))?;
        if f.kind == AudioNodeKind10::Output {
            return Err(err_graph("output node cannot feed another node"));
        }
        if t.kind == AudioNodeKind10::Source {
            return Err(err_graph("source node cannot take inputs"));
        }
        inputs.entry(*to).or_default().push(*from);
        consumers.entry(*from).or_default().push(*to);
        if f.sample_rate != t.sample_rate || f.channels != t.channels {
            conversions.push((*from, *to));
        }
    }
    for (id, ins) in &inputs {
        let node = by_id[id];
        if ins.len() > node.max_inputs {
            return Err(err_graph("node has more inputs than its maximum"));
        }
        let mut sorted = ins.clone();
        sorted.sort_unstable();
        sorted.dedup();
        if sorted.len() != ins.len() {
            return Err(err_graph("duplicate edge into a node"));
        }
    }
    // Kahn's algorithm over dependency edges.
    let mut indegree: HashMap<u32, usize> =
        nodes.iter().map(|n| (n.id, inputs.get(&n.id).map(|v| v.len()).unwrap_or(0))).collect();
    let mut ready: Vec<u32> = nodes
        .iter()
        .filter(|n| indegree[&n.id] == 0)
        .map(|n| n.id)
        .collect();
    ready.sort_unstable();
    let mut order = Vec::new();
    while let Some(id) = ready.first().copied() {
        ready.remove(0);
        order.push(id);
        if let Some(nexts) = consumers.get(&id) {
            let mut nexts = nexts.clone();
            nexts.sort_unstable();
            for next in nexts {
                let d = indegree.get_mut(&next).unwrap();
                *d -= 1;
                if *d == 0 {
                    ready.push(next);
                }
            }
            ready.sort_unstable();
        }
    }
    if order.len() != nodes.len() {
        let stuck: Vec<u32> = nodes
            .iter()
            .filter(|n| !order.contains(&n.id))
            .map(|n| n.id)
            .collect();
        return Err(err_graph(&format!(
            "graph has a cycle involving nodes {stuck:?}"
        )));
    }
    if order.last() != Some(&outputs[0].id) {
        return Err(err_graph("output node is not reachable as the final render step"));
    }
    let silent_inputs: Vec<u32> = nodes
        .iter()
        .filter(|n| {
            n.kind != AudioNodeKind10::Source
                && inputs.get(&n.id).map(|v| v.len()).unwrap_or(0) < n.max_inputs
        })
        .map(|n| n.id)
        .collect();
    Ok(RenderPlan10 { order, conversions, silent_inputs })
}

// ---------------------------------------------------------------------
// Video composition instruction sequencing
// ---------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ramp10 {
    pub start_time: f64,
    pub end_time: f64,
    pub start_value: f64,
    pub end_value: f64,
}

impl Ramp10 {
    pub fn value_at10(&self, t: f64) -> f64 {
        if t <= self.start_time {
            self.start_value
        } else if t >= self.end_time {
            self.end_value
        } else {
            let f = (t - self.start_time) / (self.end_time - self.start_time);
            self.start_value + (self.end_value - self.start_value) * f
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct LayerInstruction10 {
    pub track_id: u32,
    pub opacity: f64,
    pub opacity_ramp: Option<Ramp10>,
    pub scale: f64,
    pub scale_ramp: Option<Ramp10>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CompositionInstruction10 {
    pub start: f64,
    pub end: f64,
    pub layers: Vec<LayerInstruction10>,
    pub background: (f64, f64, f64),
}

#[derive(Debug, Clone, PartialEq)]
pub struct LayerState10 {
    pub track_id: u32,
    pub opacity: f64,
    pub scale: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FrameState10 {
    pub background: (f64, f64, f64),
    pub layers: Vec<LayerState10>,
}

/// Sequence composition instructions: sorted by start time,
/// gaps filled with background-only instructions, overlaps
/// refused (a crossfade is one instruction carrying two
/// layers with ramps, not two overlapping instructions).
pub fn sequence_instructions10(
    mut instructions: Vec<CompositionInstruction10>,
    background: (f64, f64, f64),
) -> Round10Result<Vec<CompositionInstruction10>> {
    if instructions.is_empty() {
        return Err(err_comp("composition has no instructions"));
    }
    for ins in &instructions {
        if ins.end <= ins.start {
            return Err(err_comp("instruction ends at or before its start"));
        }
        for layer in &ins.layers {
            if !(0.0..=1.0).contains(&layer.opacity) {
                return Err(err_comp("layer opacity outside 0..=1"));
            }
            if layer.scale <= 0.0 {
                return Err(err_comp("layer scale must be positive"));
            }
            for ramp in [layer.opacity_ramp, layer.scale_ramp].into_iter().flatten() {
                if ramp.end_time <= ramp.start_time
                    || ramp.start_time < ins.start
                    || ramp.end_time > ins.end
                {
                    return Err(err_comp("ramp outside its instruction's time range"));
                }
            }
        }
    }
    instructions.sort_by(|a, b| a.start.partial_cmp(&b.start).unwrap_or(std::cmp::Ordering::Equal));
    let mut out: Vec<CompositionInstruction10> = Vec::new();
    for ins in instructions {
        if let Some(prev) = out.last() {
            if ins.start < prev.end - 1e-9 {
                return Err(err_comp("instructions overlap; use one instruction with ramped layers for a crossfade"));
            }
            if ins.start > prev.end + 1e-9 {
                out.push(CompositionInstruction10 {
                    start: prev.end,
                    end: ins.start,
                    layers: Vec::new(),
                    background,
                });
            }
        }
        out.push(ins);
    }
    Ok(out)
}

/// Evaluate the frame at time t over a sequenced instruction
/// list: background plus each layer's ramped opacity and
/// scale. Times before the first instruction or past the
/// last return the nearest edge frame.
pub fn frame_at10(
    sequenced: &[CompositionInstruction10],
    t: f64,
) -> Round10Result<FrameState10> {
    if sequenced.is_empty() {
        return Err(err_comp("no instructions to evaluate"));
    }
    let ins = sequenced
        .iter()
        .find(|i| t >= i.start && t < i.end)
        .unwrap_or_else(|| {
            if t < sequenced[0].start {
                &sequenced[0]
            } else {
                sequenced.last().unwrap()
            }
        });
    let layers = ins
        .layers
        .iter()
        .map(|l| LayerState10 {
            track_id: l.track_id,
            opacity: l.opacity_ramp.map(|r| r.value_at10(t)).unwrap_or(l.opacity).clamp(0.0, 1.0),
            scale: l.scale_ramp.map(|r| r.value_at10(t)).unwrap_or(l.scale),
        })
        .collect();
    Ok(FrameState10 { background: ins.background, layers })
}

pub fn composition_duration10(sequenced: &[CompositionInstruction10]) -> f64 {
    sequenced.last().map(|i| i.end).unwrap_or(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track10(id: u32, kind: TrackKind10, lang: Option<&str>) -> MediaTrack10 {
        MediaTrack10 {
            id,
            kind,
            language: lang.map(|s| s.to_string()),
            characteristics: Vec::new(),
            channels: 2,
            bitrate: 128_000,
            is_default: false,
            enabled: true,
        }
    }

    fn prefs10() -> TrackPrefs10 {
        TrackPrefs10 {
            preferred_languages: vec!["hi-IN".to_string(), "en".to_string()],
            subtitle_mode: SubtitleMode10::Auto,
            wants_accessibility: false,
            max_channels: 0,
        }
    }

    #[test]
    fn track_selection_language_fallback() {
        let tracks = vec![
            track10(1, TrackKind10::Audio, Some("en-US")),
            track10(2, TrackKind10::Audio, Some("hi")),
            track10(3, TrackKind10::Audio, Some("fr")),
            track10(4, TrackKind10::Subtitle, Some("en")),
        ];
        let sel = select_tracks10(&tracks, &prefs10()).unwrap();
        // hi (primary match on first preference) beats en-US.
        assert_eq!(sel.audio, Some(2));
        // Audio language is preferred: subtitles hidden.
        assert_eq!(sel.subtitle, None);

        let mut french_prefs = prefs10();
        french_prefs.preferred_languages = vec!["fr".to_string()];
        let sel = select_tracks10(&tracks, &french_prefs).unwrap();
        assert_eq!(sel.audio, Some(3));
        // Exact tag beats primary match within one preference.
        let tracks2 = vec![
            track10(1, TrackKind10::Audio, Some("en-GB")),
            track10(2, TrackKind10::Audio, Some("en-US")),
        ];
        let mut p = prefs10();
        p.preferred_languages = vec!["en-US".to_string()];
        assert_eq!(select_tracks10(&tracks2, &p).unwrap().audio, Some(2));
    }

    #[test]
    fn track_selection_subtitle_modes() {
        let mut forced = track10(5, TrackKind10::Subtitle, Some("en"));
        forced.characteristics = vec!["forced-subtitle".to_string()];
        let tracks = vec![
            track10(1, TrackKind10::Audio, Some("ja")),
            track10(4, TrackKind10::Subtitle, Some("en")),
            forced,
        ];
        // Auto with an unpreferred audio language shows subs.
        let sel = select_tracks10(&tracks, &prefs10()).unwrap();
        assert_eq!(sel.subtitle, Some(5));
        // Off hides even the forced track.
        let mut off = prefs10();
        off.subtitle_mode = SubtitleMode10::Off;
        assert_eq!(select_tracks10(&tracks, &off).unwrap().subtitle, None);
        // On picks by language preference.
        let mut on = prefs10();
        on.subtitle_mode = SubtitleMode10::On;
        on.preferred_languages = vec!["en".to_string()];
        assert!(select_tracks10(&tracks, &on).unwrap().subtitle.is_some());
        // No audio at all is an error.
        assert!(select_tracks10(&tracks[1..], &prefs10()).is_err());
    }

    #[test]
    fn track_selection_accessibility_and_channels() {
        let mut described = track10(2, TrackKind10::Audio, Some("en"));
        described.characteristics = vec!["describes-video".to_string()];
        let mut surround = track10(3, TrackKind10::Audio, Some("en"));
        surround.channels = 6;
        let tracks = vec![track10(1, TrackKind10::Audio, Some("en")), described, surround];
        let mut p = prefs10();
        p.preferred_languages = vec!["en".to_string()];
        p.wants_accessibility = true;
        assert_eq!(select_tracks10(&tracks, &p).unwrap().audio, Some(2));
        // Channel cap excludes the 6-channel track from a
        // plain pick between id 1 and id 3.
        let tracks = vec![track10(1, TrackKind10::Audio, Some("en")), {
            let mut s = track10(3, TrackKind10::Audio, Some("en"));
            s.channels = 6;
            s.is_default = true;
            s
        }];
        let mut p = prefs10();
        p.preferred_languages = vec!["en".to_string()];
        p.max_channels = 2;
        assert_eq!(select_tracks10(&tracks, &p).unwrap().audio, Some(1));
    }

    const PLAYLIST10: &str = "#EXTM3U\n#EXT-X-DATERANGE:ID=\"ad1\",CLASS=\"com.apple.hls.interstitial\",START-DATE=\"30.0\",DURATION=15.0,X-ASSET-URI=\"ad.m3u8\",X-RESUME-OFFSET=0,X-SNAP=\"OUT\"\n#EXT-X-DATERANGE:ID=\"cue\",START-DATE=\"10.0\",DURATION=5.0\n#EXT-X-DATERANGE:ID=\"ad2\",CLASS=\"com.apple.hls.interstitial\",START-DATE=\"90.0\",DURATION=20.0,X-ASSET-LIST=\"ads.json\",X-PLAYOUT-LIMIT=8,X-SNAP=\"IN\"\n#EXTINF:6.0,\nseg.ts\n";

    #[test]
    fn interstitial_parsing() {
        let items = parse_interstitials10(PLAYLIST10).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].id, "ad1");
        assert_eq!(items[0].snap, vec!["OUT".to_string()]);
        assert_eq!(items[1].playout_limit, Some(8.0));
        let dup = PLAYLIST10.replace("ad2", "ad1");
        assert!(parse_interstitials10(&dup).is_err());
        let no_asset = "#EXT-X-DATERANGE:ID=\"x\",CLASS=\"com.apple.hls.interstitial\",START-DATE=\"1.0\"\n";
        assert!(parse_interstitials10(no_asset).is_err());
    }

    #[test]
    fn interstitial_scheduling() {
        let items = parse_interstitials10(PLAYLIST10).unwrap();
        let mut sched = InterstitialScheduler10::new10(items);
        assert_eq!(sched.advance10(10.0), InterstitialAction10::None);
        match sched.advance10(30.0) {
            InterstitialAction10::Play { id, play_for, .. } => {
                assert_eq!(id, "ad1");
                assert_eq!(play_for, 15.0);
            }
            other => panic!("expected play, got {other:?}"),
        }
        // Played once: advancing inside again skips.
        assert_eq!(
            sched.advance10(31.0),
            InterstitialAction10::SkipPlayed { id: "ad1".to_string() }
        );
        // Seek into ad2 (IN snap): target snaps to its start
        // and the playout limit caps play at 8s.
        let (target, action) = sched.seek10(95.0);
        assert_eq!(target, 90.0);
        match action {
            InterstitialAction10::Play { play_for, .. } => assert_eq!(play_for, 8.0),
            other => panic!("expected play, got {other:?}"),
        }
        assert_eq!(sched.played_count10(), 2);
    }

    #[test]
    fn interstitial_seek_out_snap() {
        let items = parse_interstitials10(PLAYLIST10).unwrap();
        let mut sched = InterstitialScheduler10::new10(items);
        let (target, action) = sched.seek10(35.0);
        assert_eq!(target, 45.0);
        assert_eq!(action, InterstitialAction10::None);
        assert_eq!(sched.played_count10(), 1);
        let (target, action) = sched.seek10(10.0);
        assert_eq!(target, 10.0);
        assert_eq!(action, InterstitialAction10::None);
    }

    fn node10(id: u32, kind: AudioNodeKind10, rate: u32, ch: u32, max: usize) -> AudioNode10 {
        AudioNode10 { id, kind, sample_rate: rate, channels: ch, max_inputs: max }
    }

    #[test]
    fn audio_graph_render_order() {
        let nodes = vec![
            node10(1, AudioNodeKind10::Source, 44100, 2, 0),
            node10(2, AudioNodeKind10::Source, 48000, 2, 0),
            node10(3, AudioNodeKind10::Mixer, 48000, 2, 4),
            node10(4, AudioNodeKind10::Effect, 48000, 2, 1),
            node10(5, AudioNodeKind10::Output, 48000, 2, 1),
        ];
        let edges = [(1, 3), (2, 3), (3, 4), (4, 5)];
        let plan = render_order10(&nodes, &edges).unwrap();
        assert_eq!(plan.order.last(), Some(&5));
        let pos = |id: u32| plan.order.iter().position(|n| *n == id).unwrap();
        assert!(pos(1) < pos(3) && pos(2) < pos(3) && pos(3) < pos(4) && pos(4) < pos(5));
        // Only the 44.1k source converts.
        assert_eq!(plan.conversions, vec![(1, 3)]);
        // The mixer has 2 of 4 inputs: reported silent.
        assert_eq!(plan.silent_inputs, vec![3]);
    }

    #[test]
    fn audio_graph_refusals() {
        let nodes = vec![
            node10(1, AudioNodeKind10::Effect, 48000, 2, 1),
            node10(2, AudioNodeKind10::Effect, 48000, 2, 1),
            node10(3, AudioNodeKind10::Output, 48000, 2, 1),
        ];
        // Cycle 1 -> 2 -> 1.
        assert!(render_order10(&nodes, &[(1, 2), (2, 1), (2, 3)]).is_err());
        // Two outputs.
        let two_out = vec![
            node10(1, AudioNodeKind10::Output, 48000, 2, 1),
            node10(2, AudioNodeKind10::Output, 48000, 2, 1),
        ];
        assert!(render_order10(&two_out, &[]).is_err());
        // Too many inputs.
        let nodes = vec![
            node10(1, AudioNodeKind10::Source, 48000, 2, 0),
            node10(2, AudioNodeKind10::Source, 48000, 2, 0),
            node10(3, AudioNodeKind10::Effect, 48000, 2, 1),
            node10(4, AudioNodeKind10::Output, 48000, 2, 1),
        ];
        assert!(render_order10(&nodes, &[(1, 3), (2, 3), (3, 4)]).is_err());
    }

    fn layer10(track: u32, opacity: f64) -> LayerInstruction10 {
        LayerInstruction10 { track_id: track, opacity, opacity_ramp: None, scale: 1.0, scale_ramp: None }
    }

    #[test]
    fn composition_sequencing_fills_gaps() {
        let ins = vec![
            CompositionInstruction10 {
                start: 10.0,
                end: 20.0,
                layers: vec![layer10(2, 1.0)],
                background: (0.0, 0.0, 0.0),
            },
            CompositionInstruction10 {
                start: 0.0,
                end: 5.0,
                layers: vec![layer10(1, 1.0)],
                background: (0.0, 0.0, 0.0),
            },
        ];
        let seq = sequence_instructions10(ins, (0.1, 0.1, 0.1)).unwrap();
        assert_eq!(seq.len(), 3);
        assert_eq!(seq[1].start, 5.0);
        assert_eq!(seq[1].end, 10.0);
        assert!(seq[1].layers.is_empty());
        assert_eq!(composition_duration10(&seq), 20.0);
        let gap = frame_at10(&seq, 7.0).unwrap();
        assert!(gap.layers.is_empty());
        assert_eq!(gap.background, (0.1, 0.1, 0.1));
    }

    #[test]
    fn composition_crossfade_and_refusals() {
        let mut fading_out = layer10(1, 1.0);
        fading_out.opacity_ramp = Some(Ramp10 { start_time: 4.0, end_time: 6.0, start_value: 1.0, end_value: 0.0 });
        let mut fading_in = layer10(2, 0.0);
        fading_in.opacity_ramp = Some(Ramp10 { start_time: 4.0, end_time: 6.0, start_value: 0.0, end_value: 1.0 });
        let seq = sequence_instructions10(
            vec![CompositionInstruction10 {
                start: 0.0,
                end: 10.0,
                layers: vec![fading_out, fading_in],
                background: (0.0, 0.0, 0.0),
            }],
            (0.0, 0.0, 0.0),
        )
        .unwrap();
        let mid = frame_at10(&seq, 5.0).unwrap();
        assert_eq!(mid.layers.len(), 2);
        assert!((mid.layers[0].opacity - 0.5).abs() < 1e-9);
        assert!((mid.layers[1].opacity - 0.5).abs() < 1e-9);
        let end = frame_at10(&seq, 9.0).unwrap();
        assert_eq!(end.layers[0].opacity, 0.0);
        assert_eq!(end.layers[1].opacity, 1.0);
        // Overlapping instructions are refused.
        let overlap = vec![
            CompositionInstruction10 { start: 0.0, end: 10.0, layers: vec![], background: (0.0, 0.0, 0.0) },
            CompositionInstruction10 { start: 5.0, end: 12.0, layers: vec![], background: (0.0, 0.0, 0.0) },
        ];
        assert!(sequence_instructions10(overlap, (0.0, 0.0, 0.0)).is_err());
        // Ramp outside its instruction.
        let mut bad = layer10(1, 1.0);
        bad.opacity_ramp = Some(Ramp10 { start_time: 9.0, end_time: 11.0, start_value: 1.0, end_value: 0.0 });
        let bad_ins = vec![CompositionInstruction10 {
            start: 0.0,
            end: 10.0,
            layers: vec![bad],
            background: (0.0, 0.0, 0.0),
        }];
        assert!(sequence_instructions10(bad_ins, (0.0, 0.0, 0.0)).is_err());
    }
}
