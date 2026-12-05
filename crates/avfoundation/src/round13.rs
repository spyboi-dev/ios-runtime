//! Round 13: HLS interstitial scheduling, audio route changes,
//! video composition layer instructions, and speech synthesis
//! utterance queuing.

use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum Round13Error {
    Interstitial(String),
    Route(String),
    Composition(String),
    Speech(String),
}

impl fmt::Display for Round13Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Round13Error::Interstitial(m) => write!(f, "interstitial: {m}"),
            Round13Error::Route(m) => write!(f, "route: {m}"),
            Round13Error::Composition(m) => write!(f, "composition: {m}"),
            Round13Error::Speech(m) => write!(f, "speech: {m}"),
        }
    }
}

impl std::error::Error for Round13Error {}

pub type Round13Result<T> = Result<T, Round13Error>;

fn err_int(msg: &str) -> Round13Error {
    Round13Error::Interstitial(msg.to_string())
}
fn err_comp(msg: &str) -> Round13Error {
    Round13Error::Composition(msg.to_string())
}
fn err_speech(msg: &str) -> Round13Error {
    Round13Error::Speech(msg.to_string())
}

fn check_time(v: f64, what: &str) -> Round13Result<()> {
    if !v.is_finite() || v < 0.0 {
        return Err(Round13Error::Interstitial(format!("invalid {what}")));
    }
    Ok(())
}

// ---------------------------------------------------------------------
// HLS interstitial scheduling (AVPlayerInterstitialEvent)

#[derive(Debug, Clone, PartialEq)]
pub struct Interstitial13 {
    pub id: String,
    /// Start time on the primary content timeline.
    pub start: f64,
    /// Planned duration; may be shortened by early skip.
    pub duration: f64,
    /// Where primary playback resumes after the interstitial
    /// (defaults to `start`).
    pub resume_offset: Option<f64>,
    /// Cue: "pre", "post", or "mid" roll.
    pub cue: Cue13,
    /// Whether the viewer may skip.
    pub skippable: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Cue13 {
    Pre,
    Mid,
    Post,
}

impl Interstitial13 {
    pub fn resume_point(&self) -> f64 {
        self.resume_offset.unwrap_or(self.start)
    }
    /// Content time consumed by playing this interstitial: the
    /// resume point may jump ahead (skipping content) or back.
    pub fn content_consumed(&self) -> f64 {
        self.resume_point() - self.start
    }
}

/// A validated interstitial schedule over a primary item.
#[derive(Debug, Clone, PartialEq)]
pub struct InterstitialSchedule13 {
    pub content_duration: f64,
    pub events: Vec<Interstitial13>,
}

pub fn schedule_interstitials13(
    content_duration: f64,
    events: &[Interstitial13],
) -> Round13Result<InterstitialSchedule13> {
    check_time(content_duration, "content duration")?;
    if content_duration == 0.0 {
        return Err(err_int("content duration must be positive"));
    }
    let mut ids: Vec<&str> = Vec::new();
    for e in events {
        if e.id.is_empty() {
            return Err(err_int("interstitial with empty id"));
        }
        if ids.contains(&e.id.as_str()) {
            return Err(err_int(&format!("duplicate interstitial id {}", e.id)));
        }
        ids.push(&e.id);
        check_time(e.start, "interstitial start")?;
        check_time(e.duration, "interstitial duration")?;
        if e.duration == 0.0 {
            return Err(err_int(&format!("interstitial {} has zero duration", e.id)));
        }
        match e.cue {
            Cue13::Pre if e.start != 0.0 => {
                return Err(err_int(&format!(
                    "pre-roll {} must start at 0",
                    e.id
                )))
            }
            Cue13::Post if e.start != content_duration => {
                return Err(err_int(&format!(
                    "post-roll {} must start at content end",
                    e.id
                )))
            }
            Cue13::Mid if e.start <= 0.0 || e.start >= content_duration => {
                return Err(err_int(&format!(
                    "mid-roll {} must start inside the content",
                    e.id
                )))
            }
            _ => {}
        }
        let resume = e.resume_point();
        if !(0.0..=content_duration).contains(&resume) {
            return Err(err_int(&format!(
                "interstitial {} resume point outside content",
                e.id
            )));
        }
    }
    let mut sorted: Vec<Interstitial13> = events.to_vec();
    sorted.sort_by(|a, b| a.start.partial_cmp(&b.start).unwrap());
    // Two interstitials may share a start only as a pod; pods play
    // back to back, so equal starts are allowed but a resume point
    // may not jump over a later interstitial's start.
    for w in sorted.windows(2) {
        if w[0].resume_point() > w[1].start && w[0].start != w[1].start {
            return Err(err_int(&format!(
                "interstitial {} resume point skips {}",
                w[0].id, w[1].id
            )));
        }
    }
    Ok(InterstitialSchedule13 {
        content_duration,
        events: sorted,
    })
}

impl InterstitialSchedule13 {
    /// Total presentation duration: content plus every
    /// interstitial, minus content skipped by resume offsets.
    pub fn presentation_duration13(&self) -> f64 {
        let ads: f64 = self.events.iter().map(|e| e.duration).sum();
        let skipped: f64 = self.events.iter().map(|e| e.content_consumed()).sum();
        self.content_duration + ads - skipped
    }

    /// Map a presentation time to what is on screen: either
    /// primary content at some content time, or an interstitial
    /// at some offset into it.
    pub fn locate13(&self, presentation_time: f64) -> Round13Result<Located13> {
        check_time(presentation_time, "presentation time")?;
        let total = self.presentation_duration13();
        if presentation_time > total {
            return Err(err_int("presentation time past the end"));
        }
        let mut pres = 0.0; // presentation cursor
        let mut content = 0.0; // content cursor
        for e in &self.events {
            // Content segment before this interstitial.
            let seg = e.start - content;
            if seg > 0.0 {
                if presentation_time < pres + seg {
                    return Ok(Located13::Content(content + (presentation_time - pres)));
                }
                pres += seg;
            }
            if presentation_time < pres + e.duration {
                return Ok(Located13::Interstitial {
                    id: e.id.clone(),
                    offset: presentation_time - pres,
                });
            }
            pres += e.duration;
            content = e.resume_point();
        }
        Ok(Located13::Content(content + (presentation_time - pres)))
    }

    /// Presentation time at which a content time appears, or None
    /// when the content time is skipped by a resume offset.
    pub fn presentation_time_of13(&self, content_time: f64) -> Option<f64> {
        if !(0.0..=self.content_duration).contains(&content_time) {
            return None;
        }
        let mut pres = 0.0;
        let mut content = 0.0;
        for e in &self.events {
            if content_time < e.start {
                return Some(pres + (content_time - content));
            }
            pres += e.start - content;
            pres += e.duration;
            if content_time < e.resume_point() {
                return None; // skipped by this interstitial
            }
            content = e.resume_point();
        }
        Some(pres + (content_time - content))
    }

    /// Interstitials that would play when seeking to
    /// `content_time` from `from_time`: seeking forward past a
    /// mid-roll triggers it (unless it already played).
    pub fn triggered_by_seek13(
        &self,
        from_time: f64,
        to_time: f64,
        played: &[String],
    ) -> Vec<String> {
        if to_time <= from_time {
            return Vec::new();
        }
        self.events
            .iter()
            .filter(|e| {
                e.cue == Cue13::Mid
                    && e.start > from_time
                    && e.start <= to_time
                    && !played.contains(&e.id)
            })
            .map(|e| e.id.clone())
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Located13 {
    Content(f64),
    Interstitial { id: String, offset: f64 },
}

// ---------------------------------------------------------------------
// Audio route changes (AVAudioSession route change notifications)

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RouteChangeReason13 {
    Unknown,
    NewDeviceAvailable,
    OldDeviceUnavailable,
    CategoryChange,
    Override,
    WakeFromSleep,
    NoSuitableRouteForCategory,
    RouteConfigurationChange,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PlaybackDecision13 {
    Continue,
    Pause,
    ContinueOnNewRoute,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AudioRoute13 {
    pub outputs: Vec<String>,
    pub inputs: Vec<String>,
}

impl AudioRoute13 {
    pub fn new(outputs: Vec<String>, inputs: Vec<String>) -> Self {
        AudioRoute13 { outputs, inputs }
    }

    pub fn has_headphones(&self) -> bool {
        self.outputs
            .iter()
            .any(|o| o.contains("Headphones") || o.contains("Headset"))
    }

    pub fn has_bluetooth(&self) -> bool {
        self.outputs.iter().any(|o| o.contains("Bluetooth"))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RouteState13 {
    pub current: AudioRoute13,
    pub playing: bool,
    /// Number of times playback was paused by a route change.
    pub route_pauses: usize,
}

impl RouteState13 {
    pub fn new(route: AudioRoute13) -> Self {
        RouteState13 {
            current: route,
            playing: false,
            route_pauses: 0,
        }
    }

    /// Apply a route change and decide what playback should do.
    /// Losing the output device (headphones unplugged) pauses;
    /// gaining a device or a category change keeps playing.
    pub fn apply_change13(
        &mut self,
        reason: RouteChangeReason13,
        new_route: AudioRoute13,
    ) -> PlaybackDecision13 {
        let lost_headphones = self.current.has_headphones() && !new_route.has_headphones();
        let lost_bluetooth = self.current.has_bluetooth() && !new_route.has_bluetooth();
        let decision = match reason {
            RouteChangeReason13::OldDeviceUnavailable => {
                if lost_headphones || lost_bluetooth || new_route.outputs.is_empty() {
                    PlaybackDecision13::Pause
                } else {
                    PlaybackDecision13::ContinueOnNewRoute
                }
            }
            RouteChangeReason13::NewDeviceAvailable
            | RouteChangeReason13::RouteConfigurationChange => {
                PlaybackDecision13::ContinueOnNewRoute
            }
            RouteChangeReason13::NoSuitableRouteForCategory => PlaybackDecision13::Pause,
            _ => PlaybackDecision13::Continue,
        };
        if decision == PlaybackDecision13::Pause && self.playing {
            self.playing = false;
            self.route_pauses += 1;
        }
        self.current = new_route;
        decision
    }
}

/// The classic headphone-unplug check from Apple's docs: pause
/// when the previous route had headphones and the new one does not.
pub fn should_pause_for_route_change13(
    reason: RouteChangeReason13,
    previous: &AudioRoute13,
    current: &AudioRoute13,
) -> bool {
    reason == RouteChangeReason13::OldDeviceUnavailable
        && previous.has_headphones()
        && !current.has_headphones()
}

// ---------------------------------------------------------------------
// Video composition layer instructions (AVVideoComposition)

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ramp13 {
    pub start_time: f64,
    pub end_time: f64,
    pub from: f64,
    pub to: f64,
}

impl Ramp13 {
    pub fn new(start_time: f64, end_time: f64, from: f64, to: f64) -> Round13Result<Self> {
        if !start_time.is_finite()
            || !end_time.is_finite()
            || end_time <= start_time
            || !from.is_finite()
            || !to.is_finite()
        {
            return Err(err_comp("invalid ramp"));
        }
        Ok(Ramp13 {
            start_time,
            end_time,
            from,
            to,
        })
    }

    pub fn value_at(&self, t: f64) -> f64 {
        if t <= self.start_time {
            self.from
        } else if t >= self.end_time {
            self.to
        } else {
            self.from + (self.to - self.from) * (t - self.start_time)
                / (self.end_time - self.start_time)
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct LayerInstruction13 {
    pub track_id: u32,
    pub opacity: f64,
    pub opacity_ramps: Vec<Ramp13>,
    /// Crop rectangle (x, y, w, h) in source pixels.
    pub crop: Option<[f64; 4]>,
    /// Affine transform (a, b, c, d, tx, ty) at instruction start.
    pub transform: [f64; 6],
    pub transform_ramps: Vec<(Ramp13, [f64; 6])>,
}

impl LayerInstruction13 {
    pub fn new(track_id: u32) -> Self {
        LayerInstruction13 {
            track_id,
            opacity: 1.0,
            opacity_ramps: Vec::new(),
            crop: None,
            transform: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
            transform_ramps: Vec::new(),
        }
    }

    pub fn opacity_at13(&self, t: f64) -> f64 {
        // The last ramp covering t wins; before the first ramp the
        // base opacity holds; after a ramp its end value holds
        // until a later ramp starts.
        let mut value = self.opacity;
        for r in &self.opacity_ramps {
            if t >= r.start_time {
                value = r.value_at(t);
            }
        }
        value.clamp(0.0, 1.0)
    }

    pub fn transform_at13(&self, t: f64) -> [f64; 6] {
        let mut current = self.transform;
        for (ramp, target) in &self.transform_ramps {
            if t >= ramp.start_time {
                let f = if t >= ramp.end_time {
                    1.0
                } else {
                    (t - ramp.start_time) / (ramp.end_time - ramp.start_time)
                };
                for i in 0..6 {
                    current[i] = current[i] + (target[i] - current[i]) * f;
                }
            }
        }
        current
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CompositionInstruction13 {
    pub start: f64,
    pub end: f64,
    pub layers: Vec<LayerInstruction13>,
    /// Background color (r, g, b, a) behind the layers.
    pub background: [f64; 4],
}

#[derive(Debug, Clone, PartialEq)]
pub struct VideoComposition13 {
    pub duration: f64,
    pub render_size: (u32, u32),
    pub frame_duration: f64,
    pub instructions: Vec<CompositionInstruction13>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ComposedFrame13 {
    pub time: f64,
    /// (track_id, opacity, transform) per visible layer, back to front.
    pub layers: Vec<(u32, f64, [f64; 6])>,
    pub background: [f64; 4],
}

pub fn build_composition13(
    duration: f64,
    render_size: (u32, u32),
    frame_duration: f64,
    instructions: Vec<CompositionInstruction13>,
) -> Round13Result<VideoComposition13> {
    if duration <= 0.0 || !duration.is_finite() {
        return Err(err_comp("invalid composition duration"));
    }
    if render_size.0 == 0 || render_size.1 == 0 {
        return Err(err_comp("render size must be nonzero"));
    }
    if frame_duration <= 0.0 || !frame_duration.is_finite() {
        return Err(err_comp("invalid frame duration"));
    }
    if instructions.is_empty() {
        return Err(err_comp("composition with no instructions"));
    }
    let mut sorted = instructions;
    sorted.sort_by(|a, b| a.start.partial_cmp(&b.start).unwrap());
    // Instructions must tile the whole duration with no gaps or
    // overlaps (AVVideoComposition requires full coverage).
    let mut cursor = 0.0;
    for inst in &sorted {
        if inst.end <= inst.start {
            return Err(err_comp("instruction with empty time range"));
        }
        if (inst.start - cursor).abs() > 1e-9 {
            return Err(err_comp(&format!(
                "instruction gap or overlap at {}",
                inst.start
            )));
        }
        let mut tracks: Vec<u32> = Vec::new();
        for layer in &inst.layers {
            if tracks.contains(&layer.track_id) {
                return Err(err_comp(&format!(
                    "track {} appears twice in one instruction",
                    layer.track_id
                )));
            }
            tracks.push(layer.track_id);
            if !(0.0..=1.0).contains(&layer.opacity) {
                return Err(err_comp("layer opacity outside 0..=1"));
            }
            for r in &layer.opacity_ramps {
                if r.start_time < inst.start || r.end_time > inst.end {
                    return Err(err_comp("opacity ramp outside its instruction"));
                }
            }
        }
        cursor = inst.end;
    }
    if (cursor - duration).abs() > 1e-9 {
        return Err(err_comp("instructions do not cover the composition duration"));
    }
    Ok(VideoComposition13 {
        duration,
        render_size,
        frame_duration,
        instructions: sorted,
    })
}

impl VideoComposition13 {
    pub fn frame_count13(&self) -> u64 {
        (self.duration / self.frame_duration).ceil() as u64
    }

    pub fn instruction_at13(&self, t: f64) -> Option<&CompositionInstruction13> {
        self.instructions
            .iter()
            .find(|i| t >= i.start && t < i.end)
            .or_else(|| {
                if t == self.duration {
                    self.instructions.last()
                } else {
                    None
                }
            })
    }

    /// Resolve the frame at time `t`: visible layers (opacity > 0)
    /// back to front with their ramped opacity and transform.
    pub fn frame_at13(&self, t: f64) -> Round13Result<ComposedFrame13> {
        if !(0.0..=self.duration).contains(&t) {
            return Err(err_comp("frame time outside composition"));
        }
        let inst = self
            .instruction_at13(t)
            .ok_or_else(|| err_comp("no instruction covers the frame time"))?;
        let layers = inst
            .layers
            .iter()
            .filter_map(|l| {
                let opacity = l.opacity_at13(t);
                if opacity > 0.0 {
                    Some((l.track_id, opacity, l.transform_at13(t)))
                } else {
                    None
                }
            })
            .collect();
        Ok(ComposedFrame13 {
            time: t,
            layers,
            background: inst.background,
        })
    }

    /// Crossfade helper: build a two-instruction composition that
    /// fades track `b` in over track `a` during `fade` seconds.
    pub fn crossfade13(
        duration: f64,
        render_size: (u32, u32),
        frame_duration: f64,
        track_a: u32,
        track_b: u32,
        fade_start: f64,
        fade: f64,
    ) -> Round13Result<VideoComposition13> {
        if fade <= 0.0 || fade_start < 0.0 || fade_start + fade > duration {
            return Err(err_comp("invalid crossfade window"));
        }
        let mut fade_layer = LayerInstruction13::new(track_b);
        fade_layer.opacity = 0.0;
        fade_layer.opacity_ramps = vec![Ramp13::new(fade_start, fade_start + fade, 0.0, 1.0)?];
        let instructions = vec![
            CompositionInstruction13 {
                start: 0.0,
                end: fade_start + fade,
                layers: vec![LayerInstruction13::new(track_a), fade_layer],
                background: [0.0, 0.0, 0.0, 1.0],
            },
            CompositionInstruction13 {
                start: fade_start + fade,
                end: duration,
                layers: vec![LayerInstruction13::new(track_b)],
                background: [0.0, 0.0, 0.0, 1.0],
            },
        ];
        build_composition13(duration, render_size, frame_duration, instructions)
    }
}

// ---------------------------------------------------------------------
// Speech synthesis (AVSpeechSynthesizer)

pub const SPEECH_RATE_MIN13: f64 = 0.0;
pub const SPEECH_RATE_MAX13: f64 = 1.0;
pub const SPEECH_RATE_DEFAULT13: f64 = 0.5;

#[derive(Debug, Clone, PartialEq)]
pub struct Utterance13 {
    pub text: String,
    /// 0.0..=1.0, AVSpeechUtterance rate scale.
    pub rate: f64,
    /// 0.5..=2.0 pitch multiplier.
    pub pitch: f64,
    /// 0.0..=1.0.
    pub volume: f64,
    pub pre_delay: f64,
    pub post_delay: f64,
}

impl Utterance13 {
    pub fn new(text: &str) -> Round13Result<Self> {
        if text.trim().is_empty() {
            return Err(err_speech("utterance with empty text"));
        }
        Ok(Utterance13 {
            text: text.to_string(),
            rate: SPEECH_RATE_DEFAULT13,
            pitch: 1.0,
            volume: 1.0,
            pre_delay: 0.0,
            post_delay: 0.0,
        })
    }

    pub fn validate(&self) -> Round13Result<()> {
        if !(SPEECH_RATE_MIN13..=SPEECH_RATE_MAX13).contains(&self.rate) {
            return Err(err_speech("speech rate outside 0..=1"));
        }
        if !(0.5..=2.0).contains(&self.pitch) {
            return Err(err_speech("pitch multiplier outside 0.5..=2.0"));
        }
        if !(0.0..=1.0).contains(&self.volume) {
            return Err(err_speech("volume outside 0..=1"));
        }
        if self.pre_delay < 0.0 || self.post_delay < 0.0 {
            return Err(err_speech("negative utterance delay"));
        }
        Ok(())
    }

    /// Estimated speaking time: base 150 wpm at rate 0.5, scaling
    /// linearly with rate (rate 1.0 = 300 wpm, rate 0 = 75 wpm
    /// floor so time stays finite).
    pub fn estimated_duration13(&self) -> f64 {
        let words = self.text.split_whitespace().count().max(1) as f64;
        let wpm = 75.0 + 225.0 * self.rate;
        self.pre_delay + words / wpm * 60.0 + self.post_delay
    }

    /// Word boundary ranges (byte offsets) for will-speak events.
    pub fn word_ranges13(&self) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        let bytes = self.text.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            while i < bytes.len() && (bytes[i] as char).is_whitespace() {
                i += 1;
            }
            if i >= bytes.len() {
                break;
            }
            let start = i;
            while i < bytes.len() && !(bytes[i] as char).is_whitespace() {
                i += 1;
            }
            out.push((start, i - start));
        }
        out
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SpeechState13 {
    Idle,
    Speaking,
    Paused,
}

#[derive(Debug, Clone, PartialEq)]
pub enum SpeechEvent13 {
    DidStart(usize),
    WillSpeakRange(usize, usize, usize),
    DidFinish(usize),
    DidPause(usize),
    DidContinue(usize),
    DidCancel(usize),
}

/// Utterance queue with AVSpeechSynthesizer semantics: speak
/// enqueues, pause holds at a word boundary, stop discards the
/// current utterance (and optionally the queue).
#[derive(Debug, Clone, PartialEq)]
pub struct SpeechQueue13 {
    queue: Vec<Utterance13>,
    current: Option<usize>, // index into history of the active utterance
    history: Vec<Utterance13>,
    pub state: SpeechState13,
    /// Word index within the current utterance.
    word_index: usize,
    pub events: Vec<SpeechEvent13>,
}

impl Default for SpeechQueue13 {
    fn default() -> Self {
        Self::new()
    }
}

impl SpeechQueue13 {
    pub fn new() -> Self {
        SpeechQueue13 {
            queue: Vec::new(),
            current: None,
            history: Vec::new(),
            state: SpeechState13::Idle,
            word_index: 0,
            events: Vec::new(),
        }
    }

    pub fn is_speaking(&self) -> bool {
        self.state == SpeechState13::Speaking
    }

    pub fn is_paused(&self) -> bool {
        self.state == SpeechState13::Paused
    }

    pub fn pending_count13(&self) -> usize {
        self.queue.len()
    }

    pub fn speak13(&mut self, utterance: Utterance13) -> Round13Result<usize> {
        utterance.validate()?;
        let id = self.history.len() + self.queue.len();
        self.queue.push(utterance);
        if self.state == SpeechState13::Idle {
            self.start_next();
        }
        Ok(id)
    }

    fn start_next(&mut self) {
        if self.queue.is_empty() {
            self.state = SpeechState13::Idle;
            self.current = None;
            return;
        }
        let next = self.queue.remove(0);
        let id = self.history.len();
        self.history.push(next);
        self.current = Some(id);
        self.word_index = 0;
        self.state = SpeechState13::Speaking;
        self.events.push(SpeechEvent13::DidStart(id));
    }

    /// Advance one word boundary. Returns the (location, length)
    /// spoken, or finishes the utterance and starts the next.
    pub fn advance_word13(&mut self) -> Option<(usize, usize)> {
        if self.state != SpeechState13::Speaking {
            return None;
        }
        let id = self.current?;
        let ranges = self.history[id].word_ranges13();
        if self.word_index >= ranges.len() {
            self.events.push(SpeechEvent13::DidFinish(id));
            self.start_next();
            return None;
        }
        let (loc, len) = ranges[self.word_index];
        self.events
            .push(SpeechEvent13::WillSpeakRange(id, loc, len));
        self.word_index += 1;
        if self.word_index >= ranges.len() {
            self.events.push(SpeechEvent13::DidFinish(id));
            self.start_next();
        }
        Some((loc, len))
    }

    pub fn pause13(&mut self) -> bool {
        if self.state == SpeechState13::Speaking {
            self.state = SpeechState13::Paused;
            if let Some(id) = self.current {
                self.events.push(SpeechEvent13::DidPause(id));
            }
            true
        } else {
            false
        }
    }

    pub fn continue13(&mut self) -> bool {
        if self.state == SpeechState13::Paused {
            self.state = SpeechState13::Speaking;
            if let Some(id) = self.current {
                self.events.push(SpeechEvent13::DidContinue(id));
            }
            true
        } else {
            false
        }
    }

    /// Stop the current utterance; with `clear_queue` the pending
    /// utterances are cancelled too.
    pub fn stop13(&mut self, clear_queue: bool) -> bool {
        if self.state == SpeechState13::Idle {
            return false;
        }
        if let Some(id) = self.current {
            self.events.push(SpeechEvent13::DidCancel(id));
        }
        self.current = None;
        if clear_queue {
            let base = self.history.len();
            for (i, _) in self.queue.iter().enumerate() {
                self.events.push(SpeechEvent13::DidCancel(base + i));
            }
            self.queue.clear();
            self.state = SpeechState13::Idle;
        } else {
            self.start_next();
        }
        true
    }

    /// Total estimated time for current + queued utterances.
    pub fn estimated_total13(&self) -> f64 {
        let current = self
            .current
            .map(|id| self.history[id].estimated_duration13())
            .unwrap_or(0.0);
        current
            + self
                .queue
                .iter()
                .map(|u| u.estimated_duration13())
                .sum::<f64>()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ad(id: &str, start: f64, duration: f64) -> Interstitial13 {
        Interstitial13 {
            id: id.to_string(),
            start,
            duration,
            resume_offset: None,
            cue: if start == 0.0 {
                Cue13::Pre
            } else {
                Cue13::Mid
            },
            skippable: true,
        }
    }

    #[test]
    fn interstitial_schedule_maps_times() {
        let schedule =
            schedule_interstitials13(100.0, &[ad("pre", 0.0, 10.0), ad("mid", 50.0, 20.0)])
                .unwrap();
        assert_eq!(schedule.presentation_duration13(), 130.0);
        assert_eq!(
            schedule.locate13(5.0).unwrap(),
            Located13::Interstitial {
                id: "pre".into(),
                offset: 5.0
            }
        );
        assert_eq!(schedule.locate13(10.0).unwrap(), Located13::Content(0.0));
        assert_eq!(schedule.locate13(35.0).unwrap(), Located13::Content(25.0));
        assert_eq!(
            schedule.locate13(65.0).unwrap(),
            Located13::Interstitial {
                id: "mid".into(),
                offset: 5.0
            }
        );
        assert_eq!(schedule.locate13(80.0).unwrap(), Located13::Content(50.0));
        assert_eq!(schedule.presentation_time_of13(25.0), Some(35.0));
        assert_eq!(schedule.presentation_time_of13(50.0), Some(80.0));
        assert!(schedule.locate13(131.0).is_err());
    }

    #[test]
    fn interstitial_resume_offset_skips_content() {
        let mut skip_ad = ad("mid", 50.0, 20.0);
        skip_ad.resume_offset = Some(60.0);
        let schedule = schedule_interstitials13(100.0, &[skip_ad]).unwrap();
        // 10s of content skipped: total 100 + 20 - 10.
        assert_eq!(schedule.presentation_duration13(), 110.0);
        assert_eq!(schedule.presentation_time_of13(55.0), None);
        assert_eq!(schedule.presentation_time_of13(60.0), Some(70.0));
        assert_eq!(schedule.locate13(70.0).unwrap(), Located13::Content(60.0));
    }

    #[test]
    fn interstitial_validation_and_seek_triggers() {
        assert!(schedule_interstitials13(100.0, &[ad("x", 0.0, 0.0)]).is_err());
        let mut bad_pre = ad("p", 5.0, 10.0);
        bad_pre.cue = Cue13::Pre;
        assert!(schedule_interstitials13(100.0, &[bad_pre]).is_err());
        let schedule =
            schedule_interstitials13(100.0, &[ad("mid", 50.0, 20.0), ad("mid2", 80.0, 10.0)])
                .unwrap();
        assert_eq!(
            schedule.triggered_by_seek13(10.0, 90.0, &[]),
            vec!["mid".to_string(), "mid2".to_string()]
        );
        assert_eq!(
            schedule.triggered_by_seek13(10.0, 90.0, &["mid".to_string()]),
            vec!["mid2".to_string()]
        );
        assert!(schedule.triggered_by_seek13(90.0, 10.0, &[]).is_empty());
    }

    #[test]
    fn route_change_pauses_on_headphone_loss() {
        let headphones = AudioRoute13::new(vec!["Headphones".into()], vec!["Mic".into()]);
        let speaker = AudioRoute13::new(vec!["Speaker".into()], vec!["Mic".into()]);
        assert!(should_pause_for_route_change13(
            RouteChangeReason13::OldDeviceUnavailable,
            &headphones,
            &speaker
        ));
        assert!(!should_pause_for_route_change13(
            RouteChangeReason13::NewDeviceAvailable,
            &speaker,
            &headphones
        ));
        let mut state = RouteState13::new(headphones.clone());
        state.playing = true;
        let decision = state.apply_change13(
            RouteChangeReason13::OldDeviceUnavailable,
            speaker.clone(),
        );
        assert_eq!(decision, PlaybackDecision13::Pause);
        assert!(!state.playing);
        assert_eq!(state.route_pauses, 1);
        // Plugging back in does not auto-resume but keeps the route.
        let decision = state.apply_change13(
            RouteChangeReason13::NewDeviceAvailable,
            headphones,
        );
        assert_eq!(decision, PlaybackDecision13::ContinueOnNewRoute);
        assert!(state.current.has_headphones());
    }

    #[test]
    fn composition_crossfade_frames() {
        let comp =
            VideoComposition13::crossfade13(10.0, (1920, 1080), 1.0 / 30.0, 1, 2, 4.0, 2.0)
                .unwrap();
        assert_eq!(comp.frame_count13(), 300);
        let before = comp.frame_at13(2.0).unwrap();
        assert_eq!(before.layers.len(), 1);
        assert_eq!(before.layers[0].0, 1);
        let mid = comp.frame_at13(5.0).unwrap();
        assert_eq!(mid.layers.len(), 2);
        assert!((mid.layers[1].1 - 0.5).abs() < 1e-9);
        let after = comp.frame_at13(8.0).unwrap();
        assert_eq!(after.layers.len(), 1);
        assert_eq!(after.layers[0].0, 2);
        assert!(comp.frame_at13(11.0).is_err());
    }

    #[test]
    fn composition_requires_full_coverage() {
        let gap = vec![CompositionInstruction13 {
            start: 1.0,
            end: 10.0,
            layers: vec![LayerInstruction13::new(1)],
            background: [0.0; 4],
        }];
        assert!(build_composition13(10.0, (640, 480), 0.04, gap).is_err());
        let short = vec![CompositionInstruction13 {
            start: 0.0,
            end: 5.0,
            layers: vec![LayerInstruction13::new(1)],
            background: [0.0; 4],
        }];
        assert!(build_composition13(10.0, (640, 480), 0.04, short).is_err());
    }

    #[test]
    fn layer_ramps_and_transforms() {
        let mut layer = LayerInstruction13::new(1);
        layer.opacity_ramps = vec![
            Ramp13::new(0.0, 2.0, 0.0, 1.0).unwrap(),
            Ramp13::new(4.0, 6.0, 1.0, 0.25).unwrap(),
        ];
        assert_eq!(layer.opacity_at13(1.0), 0.5);
        assert_eq!(layer.opacity_at13(3.0), 1.0);
        assert_eq!(layer.opacity_at13(5.0), 0.625);
        assert_eq!(layer.opacity_at13(9.0), 0.25);
        layer.transform_ramps = vec![(
            Ramp13::new(0.0, 2.0, 0.0, 1.0).unwrap(),
            [2.0, 0.0, 0.0, 2.0, 10.0, 0.0],
        )];
        let t = layer.transform_at13(1.0);
        assert_eq!(t, [1.5, 0.0, 0.0, 1.5, 5.0, 0.0]);
    }

    #[test]
    fn speech_queue_lifecycle() {
        let mut queue = SpeechQueue13::new();
        queue.speak13(Utterance13::new("hello brave world").unwrap()).unwrap();
        queue.speak13(Utterance13::new("second one").unwrap()).unwrap();
        assert!(queue.is_speaking());
        assert_eq!(queue.pending_count13(), 1);
        assert_eq!(queue.advance_word13(), Some((0, 5)));
        assert_eq!(queue.advance_word13(), Some((6, 5)));
        assert!(queue.pause13());
        assert_eq!(queue.advance_word13(), None);
        assert!(queue.continue13());
        assert_eq!(queue.advance_word13(), Some((12, 5)));
        // First utterance finished; second started.
        assert!(queue.events.contains(&SpeechEvent13::DidFinish(0)));
        assert!(queue.events.contains(&SpeechEvent13::DidStart(1)));
        assert!(queue.stop13(true));
        assert_eq!(queue.state, SpeechState13::Idle);
        assert!(queue.events.contains(&SpeechEvent13::DidCancel(1)));
    }

    #[test]
    fn utterance_validation_and_estimates() {
        let mut u = Utterance13::new("one two three four").unwrap();
        assert_eq!(u.word_ranges13().len(), 4);
        // 4 words at 187.5 wpm (rate 0.5) = 1.28s.
        assert!((u.estimated_duration13() - 1.28).abs() < 1e-9);
        u.rate = 1.0;
        assert!((u.estimated_duration13() - 0.8).abs() < 1e-9);
        u.rate = 2.0;
        assert!(u.validate().is_err());
        assert!(Utterance13::new("   ").is_err());
    }
}
