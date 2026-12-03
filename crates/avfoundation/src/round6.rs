
//! Round 6 additions (Milestone 85): HLS playlists (master
//! playlists with variant streams and audio rendition
//! groups, media playlists with target-duration computation
//! and segment validation, attribute-list parsing with
//! quoted values, and variant selection under a bandwidth
//! cap), an audio session state machine (category and
//! option validation, activation, interruptions with resume
//! advice, route-change advice including the
//! headphone-unplug pause, and secondary-audio ducking
//! hints), video composition planning (instruction tiling
//! validation with gap and overlap reporting, opacity and
//! transform ramps interpolated per layer, and a frame plan
//! at a time), and timed metadata (an ID3v2.3/2.4 parser
//! with syncsafe sizes, unsynchronisation removal, and
//! UTF-16 text decoding, plus timed metadata groups with
//! time-based item lookup).

#[derive(Debug, Clone, PartialEq)]
pub enum Round6Error {
    InvalidPlaylist(String),
    InvalidSession(String),
    InvalidComposition(String),
    InvalidMetadata(String),
}

pub type Round6Result<T> = Result<T, Round6Error>;

// ---------- HLS playlists ----------

#[derive(Debug, Clone, PartialEq)]
pub struct HlsVariant6 {
    pub bandwidth: u64,
    pub average_bandwidth: Option<u64>,
    pub resolution: Option<(u32, u32)>,
    pub codecs: String,
    pub uri: String,
    pub audio_group: Option<String>,
    pub frame_rate: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HlsAudioRendition6 {
    pub group_id: String,
    pub name: String,
    pub language: Option<String>,
    pub uri: Option<String>,
    pub default: bool,
    pub autoselect: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HlsMaster6 {
    pub version: u32,
    pub variants: Vec<HlsVariant6>,
    pub audio: Vec<HlsAudioRendition6>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HlsSegment6 {
    pub duration: f64,
    pub uri: String,
    pub discontinuity: bool,
    pub program_date_time: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HlsPlaylistType6 {
    Vod,
    Event,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HlsMedia6 {
    pub version: u32,
    pub media_sequence: u64,
    pub playlist_type: Option<HlsPlaylistType6>,
    pub segments: Vec<HlsSegment6>,
    pub endlist: bool,
}

impl HlsMedia6 {
    /// EXT-X-TARGETDURATION: the smallest integer greater
    /// than or equal to every segment duration.
    pub fn target_duration(&self) -> u32 {
        self.segments
            .iter()
            .map(|s| s.duration.ceil() as u32)
            .max()
            .unwrap_or(0)
    }
}

fn parse_attributes6(text: &str) -> Round6Result<Vec<(String, String)>> {
    let mut out = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        let eq = rest.find('=').ok_or_else(|| {
            Round6Error::InvalidPlaylist(format!("attribute without '=' in {text:?}"))
        })?;
        let key = rest[..eq].trim().to_string();
        rest = &rest[eq + 1..];
        let value = if let Some(stripped) = rest.strip_prefix('"') {
            let end = stripped.find('"').ok_or_else(|| {
                Round6Error::InvalidPlaylist("unterminated quoted attribute".to_string())
            })?;
            let value = stripped[..end].to_string();
            rest = &stripped[end + 1..];
            value
        } else {
            let end = rest.find(',').unwrap_or(rest.len());
            let value = rest[..end].trim().to_string();
            rest = &rest[end..];
            value
        };
        out.push((key, value));
        rest = rest.strip_prefix(',').unwrap_or(rest);
    }
    Ok(out)
}

fn attr6<'a>(attrs: &'a [(String, String)], key: &str) -> Option<&'a str> {
    attrs.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

impl HlsMaster6 {
    pub fn render(&self) -> String {
        let mut out = String::new();
        out.push_str("#EXTM3U\n");
        out.push_str(&format!("#EXT-X-VERSION:{}\n", self.version));
        for rendition in &self.audio {
            out.push_str("#EXT-X-MEDIA:TYPE=AUDIO");
            out.push_str(&format!(",GROUP-ID=\"{}\"", rendition.group_id));
            out.push_str(&format!(",NAME=\"{}\"", rendition.name));
            if let Some(language) = &rendition.language {
                out.push_str(&format!(",LANGUAGE=\"{language}\""));
            }
            out.push_str(if rendition.default {
                ",DEFAULT=YES"
            } else {
                ",DEFAULT=NO"
            });
            out.push_str(if rendition.autoselect {
                ",AUTOSELECT=YES"
            } else {
                ",AUTOSELECT=NO"
            });
            if let Some(uri) = &rendition.uri {
                out.push_str(&format!(",URI=\"{uri}\""));
            }
            out.push('\n');
        }
        for variant in &self.variants {
            out.push_str(&format!("#EXT-X-STREAM-INF:BANDWIDTH={}", variant.bandwidth));
            if let Some(average) = variant.average_bandwidth {
                out.push_str(&format!(",AVERAGE-BANDWIDTH={average}"));
            }
            if let Some((w, h)) = variant.resolution {
                out.push_str(&format!(",RESOLUTION={w}x{h}"));
            }
            if let Some(rate) = variant.frame_rate {
                out.push_str(&format!(",FRAME-RATE={rate:.3}"));
            }
            out.push_str(&format!(",CODECS=\"{}\"", variant.codecs));
            if let Some(group) = &variant.audio_group {
                out.push_str(&format!(",AUDIO=\"{group}\""));
            }
            out.push('\n');
            out.push_str(&variant.uri);
            out.push('\n');
        }
        out
    }

    pub fn parse(text: &str) -> Round6Result<Self> {
        let mut lines = text.lines();
        match lines.next() {
            Some("#EXTM3U") => {}
            _ => {
                return Err(Round6Error::InvalidPlaylist(
                    "playlist must start with #EXTM3U".to_string(),
                ))
            }
        }
        let mut master = HlsMaster6 {
            version: 3,
            variants: Vec::new(),
            audio: Vec::new(),
        };
        let mut pending: Option<Vec<(String, String)>> = None;
        for line in lines {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            if let Some(rest) = line.strip_prefix("#EXT-X-VERSION:") {
                master.version = rest.trim().parse().map_err(|_| {
                    Round6Error::InvalidPlaylist("bad EXT-X-VERSION".to_string())
                })?;
            } else if let Some(rest) = line.strip_prefix("#EXT-X-MEDIA:") {
                let attrs = parse_attributes6(rest)?;
                if attr6(&attrs, "TYPE") != Some("AUDIO") {
                    continue;
                }
                master.audio.push(HlsAudioRendition6 {
                    group_id: attr6(&attrs, "GROUP-ID").unwrap_or("").to_string(),
                    name: attr6(&attrs, "NAME").unwrap_or("").to_string(),
                    language: attr6(&attrs, "LANGUAGE").map(str::to_string),
                    uri: attr6(&attrs, "URI").map(str::to_string),
                    default: attr6(&attrs, "DEFAULT") == Some("YES"),
                    autoselect: attr6(&attrs, "AUTOSELECT") == Some("YES"),
                });
            } else if let Some(rest) = line.strip_prefix("#EXT-X-STREAM-INF:") {
                if pending.is_some() {
                    return Err(Round6Error::InvalidPlaylist(
                        "EXT-X-STREAM-INF without a URI line".to_string(),
                    ));
                }
                pending = Some(parse_attributes6(rest)?);
            } else if line.starts_with('#') {
                continue;
            } else {
                let attrs = pending.take().ok_or_else(|| {
                    Round6Error::InvalidPlaylist(
                        "URI line without EXT-X-STREAM-INF".to_string(),
                    )
                })?;
                let bandwidth: u64 = attr6(&attrs, "BANDWIDTH")
                    .and_then(|v| v.parse().ok())
                    .ok_or_else(|| {
                        Round6Error::InvalidPlaylist("variant without BANDWIDTH".to_string())
                    })?;
                let resolution = attr6(&attrs, "RESOLUTION").and_then(|v| {
                    let (w, h) = v.split_once('x')?;
                    Some((w.parse().ok()?, h.parse().ok()?))
                });
                master.variants.push(HlsVariant6 {
                    bandwidth,
                    average_bandwidth: attr6(&attrs, "AVERAGE-BANDWIDTH")
                        .and_then(|v| v.parse().ok()),
                    resolution,
                    codecs: attr6(&attrs, "CODECS").unwrap_or("").to_string(),
                    uri: line.to_string(),
                    audio_group: attr6(&attrs, "AUDIO").map(str::to_string),
                    frame_rate: attr6(&attrs, "FRAME-RATE").and_then(|v| v.parse().ok()),
                });
            }
        }
        if pending.is_some() {
            return Err(Round6Error::InvalidPlaylist(
                "EXT-X-STREAM-INF without a URI line".to_string(),
            ));
        }
        Ok(master)
    }
}

impl HlsMedia6 {
    pub fn render(&self) -> String {
        let mut out = String::new();
        out.push_str("#EXTM3U\n");
        out.push_str(&format!("#EXT-X-VERSION:{}\n", self.version));
        out.push_str(&format!("#EXT-X-TARGETDURATION:{}\n", self.target_duration()));
        out.push_str(&format!("#EXT-X-MEDIA-SEQUENCE:{}\n", self.media_sequence));
        if let Some(kind) = self.playlist_type {
            out.push_str(match kind {
                HlsPlaylistType6::Vod => "#EXT-X-PLAYLIST-TYPE:VOD\n",
                HlsPlaylistType6::Event => "#EXT-X-PLAYLIST-TYPE:EVENT\n",
            });
        }
        for segment in &self.segments {
            if segment.discontinuity {
                out.push_str("#EXT-X-DISCONTINUITY\n");
            }
            if let Some(pdt) = &segment.program_date_time {
                out.push_str(&format!("#EXT-X-PROGRAM-DATE-TIME:{pdt}\n"));
            }
            out.push_str(&format!("#EXTINF:{:.3},\n", segment.duration));
            out.push_str(&segment.uri);
            out.push('\n');
        }
        if self.endlist {
            out.push_str("#EXT-X-ENDLIST\n");
        }
        out
    }

    pub fn parse(text: &str) -> Round6Result<Self> {
        let mut lines = text.lines();
        match lines.next() {
            Some("#EXTM3U") => {}
            _ => {
                return Err(Round6Error::InvalidPlaylist(
                    "playlist must start with #EXTM3U".to_string(),
                ))
            }
        }
        let mut media = HlsMedia6 {
            version: 3,
            media_sequence: 0,
            playlist_type: None,
            segments: Vec::new(),
            endlist: false,
        };
        let mut target_duration: Option<u32> = None;
        let mut pending_duration: Option<f64> = None;
        let mut pending_discontinuity = false;
        let mut pending_pdt: Option<String> = None;
        for line in lines {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            if let Some(rest) = line.strip_prefix("#EXT-X-VERSION:") {
                media.version = rest.trim().parse().map_err(|_| {
                    Round6Error::InvalidPlaylist("bad EXT-X-VERSION".to_string())
                })?;
            } else if let Some(rest) = line.strip_prefix("#EXT-X-TARGETDURATION:") {
                target_duration = Some(rest.trim().parse().map_err(|_| {
                    Round6Error::InvalidPlaylist("bad EXT-X-TARGETDURATION".to_string())
                })?);
            } else if let Some(rest) = line.strip_prefix("#EXT-X-MEDIA-SEQUENCE:") {
                media.media_sequence = rest.trim().parse().map_err(|_| {
                    Round6Error::InvalidPlaylist("bad EXT-X-MEDIA-SEQUENCE".to_string())
                })?;
            } else if let Some(rest) = line.strip_prefix("#EXT-X-PLAYLIST-TYPE:") {
                media.playlist_type = Some(match rest.trim() {
                    "VOD" => HlsPlaylistType6::Vod,
                    "EVENT" => HlsPlaylistType6::Event,
                    other => {
                        return Err(Round6Error::InvalidPlaylist(format!(
                            "unknown playlist type {other}"
                        )))
                    }
                });
            } else if line == "#EXT-X-DISCONTINUITY" {
                pending_discontinuity = true;
            } else if let Some(rest) = line.strip_prefix("#EXT-X-PROGRAM-DATE-TIME:") {
                pending_pdt = Some(rest.trim().to_string());
            } else if let Some(rest) = line.strip_prefix("#EXTINF:") {
                if pending_duration.is_some() {
                    return Err(Round6Error::InvalidPlaylist(
                        "EXTINF without a segment URI".to_string(),
                    ));
                }
                let value = rest.split(',').next().unwrap_or("");
                pending_duration = Some(value.trim().parse().map_err(|_| {
                    Round6Error::InvalidPlaylist("bad EXTINF duration".to_string())
                })?);
            } else if line == "#EXT-X-ENDLIST" {
                media.endlist = true;
            } else if line.starts_with('#') {
                continue;
            } else {
                let duration = pending_duration.take().ok_or_else(|| {
                    Round6Error::InvalidPlaylist("segment URI without EXTINF".to_string())
                })?;
                if duration < 0.0 {
                    return Err(Round6Error::InvalidPlaylist(
                        "segment duration must not be negative".to_string(),
                    ));
                }
                if let Some(target) = target_duration {
                    if duration.round() as u32 > target {
                        return Err(Round6Error::InvalidPlaylist(format!(
                            "segment duration {duration} exceeds target duration {target}"
                        )));
                    }
                }
                media.segments.push(HlsSegment6 {
                    duration,
                    uri: line.to_string(),
                    discontinuity: pending_discontinuity,
                    program_date_time: pending_pdt.take(),
                });
                pending_discontinuity = false;
            }
        }
        if pending_duration.is_some() {
            return Err(Round6Error::InvalidPlaylist(
                "EXTINF without a segment URI".to_string(),
            ));
        }
        if target_duration.is_none() {
            return Err(Round6Error::InvalidPlaylist(
                "media playlist without EXT-X-TARGETDURATION".to_string(),
            ));
        }
        Ok(media)
    }
}

/// Pick the best variant under a bandwidth cap (0 = no cap)
/// and optional maximum width: highest bandwidth wins, ties
/// break toward the larger picture.
pub fn select_variant6(
    master: &HlsMaster6,
    cap_bps: u64,
    max_width: Option<u32>,
) -> Option<&HlsVariant6> {
    master
        .variants
        .iter()
        .filter(|v| cap_bps == 0 || v.bandwidth <= cap_bps)
        .filter(|v| match (max_width, v.resolution) {
            (Some(limit), Some((w, _))) => w <= limit,
            _ => true,
        })
        .max_by(|a, b| {
            a.bandwidth.cmp(&b.bandwidth).then_with(|| {
                let area = |v: &HlsVariant6| {
                    v.resolution.map(|(w, h)| w as u64 * h as u64).unwrap_or(0)
                };
                area(a).cmp(&area(b))
            })
        })
}

/// Pick an audio rendition in a group: language match first,
/// then AUTOSELECT, then DEFAULT, then the first entry.
pub fn select_audio6<'a>(
    master: &'a HlsMaster6,
    group_id: &str,
    language: Option<&str>,
) -> Option<&'a HlsAudioRendition6> {
    let group: Vec<&HlsAudioRendition6> = master
        .audio
        .iter()
        .filter(|r| r.group_id == group_id)
        .collect();
    if let Some(language) = language {
        if let Some(found) = group
            .iter()
            .find(|r| r.language.as_deref() == Some(language) && r.autoselect)
        {
            return Some(found);
        }
        if let Some(found) = group.iter().find(|r| r.language.as_deref() == Some(language)) {
            return Some(found);
        }
    }
    group
        .iter()
        .find(|r| r.default)
        .or_else(|| group.first())
        .copied()
}

// ---------- audio session ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioCategory6 {
    Ambient,
    SoloAmbient,
    Playback,
    Record,
    PlayAndRecord,
    MultiRoute,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AudioOptions6 {
    pub mix_with_others: bool,
    pub duck_others: bool,
    pub allow_bluetooth: bool,
    pub allow_bluetooth_a2dp: bool,
    pub allow_airplay: bool,
    pub default_to_speaker: bool,
    pub interrupt_spoken_audio_and_mix_with_others: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteChangeReason6 {
    NewDeviceAvailable,
    OldDeviceUnavailable,
    CategoryChange,
    Override,
    WakeFromSleep,
    NoSuitableRouteForCategory,
    RouteConfigurationChange,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteAdvice6 {
    Continue,
    PausePlayback,
    Deactivate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HintAdvice6 {
    Duck,
    Unduck,
    None,
}

/// An AVAudioSession-style state machine.
#[derive(Debug, Clone, PartialEq)]
pub struct AudioSession6 {
    pub category: AudioCategory6,
    pub options: AudioOptions6,
    pub active: bool,
    pub interrupted: bool,
    pub playing: bool,
    pub has_input: bool,
    pub outputs: Vec<String>,
}

impl AudioSession6 {
    pub fn new(has_input: bool) -> Self {
        Self {
            category: AudioCategory6::SoloAmbient,
            options: AudioOptions6::default(),
            active: false,
            interrupted: false,
            playing: false,
            has_input,
            outputs: vec!["speaker".to_string()],
        }
    }

    pub fn set_category(
        &mut self,
        category: AudioCategory6,
        options: AudioOptions6,
    ) -> Round6Result<()> {
        if options.default_to_speaker && category != AudioCategory6::PlayAndRecord {
            return Err(Round6Error::InvalidSession(
                "defaultToSpeaker requires the playAndRecord category".to_string(),
            ));
        }
        if options.allow_bluetooth
            && !matches!(
                category,
                AudioCategory6::PlayAndRecord | AudioCategory6::Record
            )
        {
            return Err(Round6Error::InvalidSession(
                "allowBluetooth requires a recording category".to_string(),
            ));
        }
        if options.mix_with_others && category == AudioCategory6::SoloAmbient {
            return Err(Round6Error::InvalidSession(
                "soloAmbient cannot mix with others".to_string(),
            ));
        }
        if options.duck_others && !options.mix_with_others && category != AudioCategory6::Ambient
        {
            return Err(Round6Error::InvalidSession(
                "duckOthers requires mixWithOthers (or the ambient category)".to_string(),
            ));
        }
        if options.interrupt_spoken_audio_and_mix_with_others && !options.mix_with_others {
            return Err(Round6Error::InvalidSession(
                "interruptSpokenAudioAndMixWithOthers requires mixWithOthers".to_string(),
            ));
        }
        if matches!(
            category,
            AudioCategory6::Record | AudioCategory6::PlayAndRecord
        ) && !self.has_input
        {
            return Err(Round6Error::InvalidSession(
                "recording category without an input route".to_string(),
            ));
        }
        self.category = category;
        self.options = options;
        Ok(())
    }

    pub fn set_active(&mut self, active: bool) -> Round6Result<()> {
        if active && self.interrupted {
            return Err(Round6Error::InvalidSession(
                "cannot activate during an interruption".to_string(),
            ));
        }
        self.active = active;
        if !active {
            self.playing = false;
        }
        Ok(())
    }

    pub fn set_playing(&mut self, playing: bool) -> Round6Result<()> {
        if playing && !self.active {
            return Err(Round6Error::InvalidSession(
                "cannot play while the session is inactive".to_string(),
            ));
        }
        if playing && self.interrupted {
            return Err(Round6Error::InvalidSession(
                "cannot play during an interruption".to_string(),
            ));
        }
        self.playing = playing;
        Ok(())
    }

    pub fn begin_interruption(&mut self) {
        self.interrupted = true;
        self.playing = false;
    }

    /// End an interruption; returns whether playback should
    /// resume (the system hint plus the session still being
    /// active).
    pub fn end_interruption(&mut self, should_resume: bool) -> bool {
        self.interrupted = false;
        should_resume && self.active
    }

    /// React to a route change. `previous_outputs` is the
    /// route set before the change; the session's outputs
    /// update to `current_outputs`.
    pub fn route_change(
        &mut self,
        reason: RouteChangeReason6,
        current_outputs: Vec<String>,
    ) -> RouteAdvice6 {
        let previous = std::mem::replace(&mut self.outputs, current_outputs);
        match reason {
            RouteChangeReason6::NoSuitableRouteForCategory => {
                self.active = false;
                self.playing = false;
                RouteAdvice6::Deactivate
            }
            RouteChangeReason6::OldDeviceUnavailable => {
                // The classic headphone-unplug case: playback
                // was going to a non-speaker route and only
                // the speaker remains.
                let had_external = previous.iter().any(|o| o != "speaker");
                let only_speaker =
                    self.outputs.iter().all(|o| o == "speaker") && !self.outputs.is_empty();
                if self.playing && had_external && only_speaker {
                    self.playing = false;
                    RouteAdvice6::PausePlayback
                } else if self.outputs.is_empty() {
                    self.playing = false;
                    RouteAdvice6::PausePlayback
                } else {
                    RouteAdvice6::Continue
                }
            }
            _ => RouteAdvice6::Continue,
        }
    }

    /// Secondary-audio hint: another app's audio started or
    /// stopped.
    pub fn secondary_audio_hint(&self, other_audio_began: bool) -> HintAdvice6 {
        if !self.options.duck_others && self.category != AudioCategory6::Ambient {
            return HintAdvice6::None;
        }
        if other_audio_began {
            HintAdvice6::Duck
        } else {
            HintAdvice6::Unduck
        }
    }
}

// ---------- video composition ----------

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TimeRange6 {
    pub start: f64,
    pub duration: f64,
}

impl TimeRange6 {
    pub fn new(start: f64, duration: f64) -> Round6Result<Self> {
        if duration < 0.0 {
            return Err(Round6Error::InvalidComposition(
                "time range duration must not be negative".to_string(),
            ));
        }
        Ok(Self { start, duration })
    }

    pub fn end(&self) -> f64 {
        self.start + self.duration
    }

    pub fn contains(&self, t: f64) -> bool {
        t >= self.start && t < self.end()
    }
}

/// A 2D affine transform (a, b, c, d, tx, ty).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Transform6 {
    pub a: f64,
    pub b: f64,
    pub c: f64,
    pub d: f64,
    pub tx: f64,
    pub ty: f64,
}

impl Transform6 {
    pub fn identity() -> Self {
        Self {
            a: 1.0,
            b: 0.0,
            c: 0.0,
            d: 1.0,
            tx: 0.0,
            ty: 0.0,
        }
    }

    pub fn lerp(&self, other: &Transform6, t: f64) -> Transform6 {
        let mix = |x: f64, y: f64| x + (y - x) * t;
        Transform6 {
            a: mix(self.a, other.a),
            b: mix(self.b, other.b),
            c: mix(self.c, other.c),
            d: mix(self.d, other.d),
            tx: mix(self.tx, other.tx),
            ty: mix(self.ty, other.ty),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OpacityRamp6 {
    pub range: TimeRange6,
    pub start_opacity: f64,
    pub end_opacity: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TransformRamp6 {
    pub range: TimeRange6,
    pub start: Transform6,
    pub end: Transform6,
}

/// One layer's instructions within a composition
/// instruction. Ramps are kept sorted by range start;
/// before the first ramp the value is its start value,
/// between ramps the previous end value holds, and after
/// the last ramp its end value holds.
#[derive(Debug, Clone, PartialEq)]
pub struct LayerInstruction6 {
    pub track_id: u32,
    pub opacity_ramps: Vec<OpacityRamp6>,
    pub transform_ramps: Vec<TransformRamp6>,
}

impl LayerInstruction6 {
    pub fn new(track_id: u32) -> Self {
        Self {
            track_id,
            opacity_ramps: Vec::new(),
            transform_ramps: Vec::new(),
        }
    }

    pub fn opacity_at(&self, t: f64) -> f64 {
        if self.opacity_ramps.is_empty() {
            return 1.0;
        }
        let mut value = self.opacity_ramps[0].start_opacity;
        for ramp in &self.opacity_ramps {
            if t < ramp.range.start {
                break;
            }
            if ramp.range.contains(t) {
                let progress = if ramp.range.duration > 0.0 {
                    (t - ramp.range.start) / ramp.range.duration
                } else {
                    1.0
                };
                return ramp.start_opacity + (ramp.end_opacity - ramp.start_opacity) * progress;
            }
            value = ramp.end_opacity;
        }
        value.clamp(0.0, 1.0)
    }

    pub fn transform_at(&self, t: f64) -> Transform6 {
        if self.transform_ramps.is_empty() {
            return Transform6::identity();
        }
        let mut value = self.transform_ramps[0].start;
        for ramp in &self.transform_ramps {
            if t < ramp.range.start {
                break;
            }
            if ramp.range.contains(t) {
                let progress = if ramp.range.duration > 0.0 {
                    (t - ramp.range.start) / ramp.range.duration
                } else {
                    1.0
                };
                return ramp.start.lerp(&ramp.end, progress);
            }
            value = ramp.end;
        }
        value
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CompositionInstruction6 {
    pub range: TimeRange6,
    /// Frontmost layer first, as in AVVideoComposition.
    pub layer_instructions: Vec<LayerInstruction6>,
    pub background_color: [f32; 4],
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlannedLayer6 {
    pub track_id: u32,
    pub opacity: f64,
    pub transform: Transform6,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FramePlan6 {
    pub layers: Vec<PlannedLayer6>,
    pub background_color: [f32; 4],
}

/// An AVVideoComposition-style instruction list. Valid
/// compositions tile [0, duration) with no gaps or overlaps.
#[derive(Debug, Clone, PartialEq)]
pub struct VideoComposition6 {
    pub render_width: u32,
    pub render_height: u32,
    pub frame_duration: f64,
    pub instructions: Vec<CompositionInstruction6>,
}

impl VideoComposition6 {
    pub fn duration(&self) -> f64 {
        self.instructions
            .iter()
            .map(|i| i.range.end())
            .fold(0.0, f64::max)
    }

    pub fn validate(&self) -> Round6Result<()> {
        if self.render_width == 0 || self.render_height == 0 {
            return Err(Round6Error::InvalidComposition(
                "render size must be positive".to_string(),
            ));
        }
        if self.frame_duration <= 0.0 {
            return Err(Round6Error::InvalidComposition(
                "frame duration must be positive".to_string(),
            ));
        }
        if self.instructions.is_empty() {
            return Err(Round6Error::InvalidComposition(
                "a composition needs at least one instruction".to_string(),
            ));
        }
        let mut sorted: Vec<&CompositionInstruction6> = self.instructions.iter().collect();
        sorted.sort_by(|a, b| a.range.start.partial_cmp(&b.range.start).unwrap());
        let mut expected_start = 0.0;
        for instruction in &sorted {
            if (instruction.range.start - expected_start).abs() > 1e-9 {
                let kind = if instruction.range.start > expected_start {
                    "gap"
                } else {
                    "overlap"
                };
                return Err(Round6Error::InvalidComposition(format!(
                    "{kind} at {}: instruction starts at {}",
                    expected_start, instruction.range.start
                )));
            }
            if instruction.range.duration <= 0.0 {
                return Err(Round6Error::InvalidComposition(
                    "instruction duration must be positive".to_string(),
                ));
            }
            expected_start = instruction.range.end();
            for layer in &instruction.layer_instructions {
                let mut ramps: Vec<&OpacityRamp6> = layer.opacity_ramps.iter().collect();
                ramps.sort_by(|a, b| a.range.start.partial_cmp(&b.range.start).unwrap());
                let mut last_end = f64::NEG_INFINITY;
                for ramp in ramps {
                    if ramp.range.start < instruction.range.start - 1e-9
                        || ramp.range.end() > instruction.range.end() + 1e-9
                    {
                        return Err(Round6Error::InvalidComposition(format!(
                            "opacity ramp on track {} escapes its instruction range",
                            layer.track_id
                        )));
                    }
                    if ramp.range.start < last_end - 1e-9 {
                        return Err(Round6Error::InvalidComposition(format!(
                            "opacity ramps on track {} overlap",
                            layer.track_id
                        )));
                    }
                    last_end = ramp.range.end();
                }
            }
        }
        Ok(())
    }

    /// The frame plan at time t: the covering instruction's
    /// layers with interpolated opacity and transform.
    pub fn frame_plan(&self, t: f64) -> Option<FramePlan6> {
        let instruction = self.instructions.iter().find(|i| i.range.contains(t))?;
        Some(FramePlan6 {
            layers: instruction
                .layer_instructions
                .iter()
                .map(|layer| PlannedLayer6 {
                    track_id: layer.track_id,
                    opacity: layer.opacity_at(t),
                    transform: layer.transform_at(t),
                })
                .collect(),
            background_color: instruction.background_color,
        })
    }
}

// ---------- timed metadata and ID3 ----------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetadataItem6 {
    pub key: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MetadataGroup6 {
    pub range: TimeRange6,
    pub items: Vec<MetadataItem6>,
}

/// Timed metadata: groups of items active over time ranges.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TimedMetadata6 {
    pub groups: Vec<MetadataGroup6>,
}

impl TimedMetadata6 {
    pub fn items_at(&self, t: f64) -> Vec<&MetadataItem6> {
        self.groups
            .iter()
            .filter(|g| g.range.contains(t))
            .flat_map(|g| g.items.iter())
            .collect()
    }

    pub fn groups_overlapping(&self, range: TimeRange6) -> Vec<&MetadataGroup6> {
        self.groups
            .iter()
            .filter(|g| g.range.start < range.end() && range.start < g.range.end())
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Id3Frame6 {
    pub id: String,
    pub text: Option<String>,
    pub raw: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Id3Tag6 {
    pub version_major: u8,
    pub version_minor: u8,
    pub frames: Vec<Id3Frame6>,
}

impl Id3Tag6 {
    pub fn text_frame(&self, id: &str) -> Option<&str> {
        self.frames
            .iter()
            .find(|f| f.id == id)
            .and_then(|f| f.text.as_deref())
    }
}

fn syncsafe6(bytes: &[u8]) -> u32 {
    bytes.iter().fold(0u32, |acc, b| (acc << 7) | (*b as u32 & 0x7F))
}

fn decode_id3_text6(data: &[u8]) -> Round6Result<String> {
    if data.is_empty() {
        return Ok(String::new());
    }
    let (encoding, payload) = (data[0], &data[1..]);
    let text = match encoding {
        0 => payload.iter().map(|b| *b as char).collect::<String>(),
        3 => String::from_utf8_lossy(payload).into_owned(),
        1 | 2 => {
            let (little_endian, units) = if encoding == 1 {
                if payload.len() >= 2 && payload[0] == 0xFF && payload[1] == 0xFE {
                    (true, &payload[2..])
                } else if payload.len() >= 2 && payload[0] == 0xFE && payload[1] == 0xFF {
                    (false, &payload[2..])
                } else {
                    (false, payload)
                }
            } else {
                (false, payload)
            };
            let units: Vec<u16> = units
                .chunks_exact(2)
                .map(|pair| {
                    if little_endian {
                        u16::from_le_bytes([pair[0], pair[1]])
                    } else {
                        u16::from_be_bytes([pair[0], pair[1]])
                    }
                })
                .collect();
            String::from_utf16_lossy(&units)
        }
        other => {
            return Err(Round6Error::InvalidMetadata(format!(
                "unknown ID3 text encoding {other}"
            )))
        }
    };
    Ok(text.trim_end_matches('\0').to_string())
}

/// Parse an ID3v2.3 or ID3v2.4 tag: syncsafe tag size,
/// frame headers (syncsafe sizes in 2.4, plain in 2.3),
/// unsynchronisation removal when the flag is set, text
/// frames decoded (Latin-1, UTF-16 with BOM, UTF-16BE,
/// UTF-8), COMM comments, and padding termination.
pub fn parse_id3_6(bytes: &[u8]) -> Round6Result<Id3Tag6> {
    if bytes.len() < 10 || &bytes[0..3] != b"ID3" {
        return Err(Round6Error::InvalidMetadata("missing ID3 header".to_string()));
    }
    let version_major = bytes[3];
    let version_minor = bytes[4];
    if version_major != 3 && version_major != 4 {
        return Err(Round6Error::InvalidMetadata(format!(
            "unsupported ID3 version 2.{version_major}"
        )));
    }
    let flags = bytes[5];
    let tag_size = syncsafe6(&bytes[6..10]) as usize;
    if 10 + tag_size > bytes.len() {
        return Err(Round6Error::InvalidMetadata(
            "ID3 tag size exceeds the data".to_string(),
        ));
    }
    let mut body = bytes[10..10 + tag_size].to_vec();
    if flags & 0x80 != 0 {
        // Unsynchronisation: 0xFF 0x00 decodes to 0xFF.
        let mut decoded = Vec::with_capacity(body.len());
        let mut i = 0;
        while i < body.len() {
            decoded.push(body[i]);
            if body[i] == 0xFF && body.get(i + 1) == Some(&0x00) {
                i += 1;
            }
            i += 1;
        }
        body = decoded;
    }
    let mut frames = Vec::new();
    let mut at = 0usize;
    while at + 10 <= body.len() {
        if body[at] == 0 {
            break; // padding
        }
        let id_bytes = &body[at..at + 4];
        if !id_bytes.iter().all(|b| b.is_ascii_alphanumeric()) {
            return Err(Round6Error::InvalidMetadata(
                "invalid ID3 frame id".to_string(),
            ));
        }
        let id = String::from_utf8_lossy(id_bytes).into_owned();
        let size = if version_major == 4 {
            syncsafe6(&body[at + 4..at + 8]) as usize
        } else {
            u32::from_be_bytes([body[at + 4], body[at + 5], body[at + 6], body[at + 7]]) as usize
        };
        let payload_at = at + 10;
        if payload_at + size > body.len() {
            return Err(Round6Error::InvalidMetadata(format!(
                "ID3 frame {id} extends past the tag"
            )));
        }
        let payload = &body[payload_at..payload_at + size];
        let text = if id.starts_with('T') {
            Some(decode_id3_text6(payload)?)
        } else if id == "COMM" {
            // encoding, language (3), descriptor, text.
            if payload.len() < 4 {
                return Err(Round6Error::InvalidMetadata(
                    "COMM frame truncated".to_string(),
                ));
            }
            let encoding = payload[0];
            let rest = &payload[4..];
            let descriptor_end = if encoding == 1 || encoding == 2 {
                rest.windows(2)
                    .position(|w| w == [0, 0])
                    .map(|p| p + 2)
                    .unwrap_or(rest.len())
            } else {
                rest.iter().position(|b| *b == 0).map(|p| p + 1).unwrap_or(rest.len())
            };
            let mut text_bytes = vec![encoding];
            text_bytes.extend_from_slice(&rest[descriptor_end.min(rest.len())..]);
            Some(decode_id3_text6(&text_bytes)?)
        } else {
            None
        };
        frames.push(Id3Frame6 {
            id,
            text,
            raw: payload.to_vec(),
        });
        at = payload_at + size;
    }
    Ok(Id3Tag6 {
        version_major,
        version_minor,
        frames,
    })
}

/// Map an ID3 tag's common frames to a timed metadata group
/// over the given range.
pub fn metadata_from_id3_6(tag: &Id3Tag6, range: TimeRange6) -> MetadataGroup6 {
    let mapping = [
        ("TIT2", "title"),
        ("TPE1", "artist"),
        ("TALB", "album"),
        ("TCON", "genre"),
        ("TYER", "year"),
        ("COMM", "comment"),
    ];
    let mut items = Vec::new();
    for (frame_id, key) in mapping {
        if let Some(text) = tag.text_frame(frame_id) {
            items.push(MetadataItem6 {
                key: key.to_string(),
                value: text.to_string(),
            });
        }
    }
    MetadataGroup6 { range, items }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn master() -> HlsMaster6 {
        HlsMaster6 {
            version: 6,
            variants: vec![
                HlsVariant6 {
                    bandwidth: 800_000,
                    average_bandwidth: Some(700_000),
                    resolution: Some((640, 360)),
                    codecs: "avc1.4d401f,mp4a.40.2".to_string(),
                    uri: "low/index.m3u8".to_string(),
                    audio_group: Some("aud".to_string()),
                    frame_rate: Some(29.97),
                },
                HlsVariant6 {
                    bandwidth: 2_500_000,
                    average_bandwidth: None,
                    resolution: Some((1280, 720)),
                    codecs: "avc1.640028,mp4a.40.2".to_string(),
                    uri: "mid/index.m3u8".to_string(),
                    audio_group: Some("aud".to_string()),
                    frame_rate: None,
                },
                HlsVariant6 {
                    bandwidth: 6_000_000,
                    average_bandwidth: None,
                    resolution: Some((1920, 1080)),
                    codecs: "avc1.640032,mp4a.40.2".to_string(),
                    uri: "hi/index.m3u8".to_string(),
                    audio_group: Some("aud".to_string()),
                    frame_rate: Some(59.94),
                },
            ],
            audio: vec![
                HlsAudioRendition6 {
                    group_id: "aud".to_string(),
                    name: "English".to_string(),
                    language: Some("en".to_string()),
                    uri: Some("audio/en.m3u8".to_string()),
                    default: true,
                    autoselect: true,
                },
                HlsAudioRendition6 {
                    group_id: "aud".to_string(),
                    name: "Hindi".to_string(),
                    language: Some("hi".to_string()),
                    uri: Some("audio/hi.m3u8".to_string()),
                    default: false,
                    autoselect: true,
                },
            ],
        }
    }

    #[test]
    fn hls_master_round_trip_and_selection() {
        let master = master();
        let rendered = master.render();
        let parsed = HlsMaster6::parse(&rendered).unwrap();
        assert_eq!(parsed, master);
        // Quoted CODECS with a comma survived the round trip.
        assert_eq!(parsed.variants[0].codecs, "avc1.4d401f,mp4a.40.2");

        assert_eq!(select_variant6(&master, 0, None).unwrap().uri, "hi/index.m3u8");
        assert_eq!(
            select_variant6(&master, 3_000_000, None).unwrap().uri,
            "mid/index.m3u8"
        );
        assert_eq!(
            select_variant6(&master, 0, Some(1000)).unwrap().uri,
            "low/index.m3u8"
        );
        assert!(select_variant6(&master, 100, None).is_none());
        assert_eq!(select_audio6(&master, "aud", Some("hi")).unwrap().name, "Hindi");
        assert_eq!(select_audio6(&master, "aud", None).unwrap().name, "English");
        assert!(select_audio6(&master, "nope", None).is_none());

        assert!(HlsMaster6::parse("#EXT-X-VERSION:6\n").is_err());
        assert!(HlsMaster6::parse("#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1\n").is_err());
    }

    #[test]
    fn hls_media_round_trip_and_validation() {
        let media = HlsMedia6 {
            version: 6,
            media_sequence: 42,
            playlist_type: Some(HlsPlaylistType6::Vod),
            segments: (0..21)
                .map(|i| HlsSegment6 {
                    duration: if i == 3 { 9.6 } else { 6.0 },
                    uri: format!("seg{i}.ts"),
                    discontinuity: i == 10,
                    program_date_time: if i == 0 {
                        Some("2026-12-03T00:00:00.000Z".to_string())
                    } else {
                        None
                    },
                })
                .collect(),
            endlist: true,
        };
        assert_eq!(media.target_duration(), 10);
        let rendered = media.render();
        assert!(rendered.contains("#EXT-X-TARGETDURATION:10"));
        assert!(rendered.contains("#EXT-X-DISCONTINUITY"));
        let parsed = HlsMedia6::parse(&rendered).unwrap();
        assert_eq!(parsed.segments.len(), 21);
        assert_eq!(parsed.media_sequence, 42);
        assert!(parsed.segments[10].discontinuity);
        assert_eq!(
            parsed.segments[0].program_date_time.as_deref(),
            Some("2026-12-03T00:00:00.000Z")
        );
        assert_eq!(parsed, media);

        // A segment longer than the target duration (rounded)
        // is rejected.
        let bad = "#EXTM3U\n#EXT-X-TARGETDURATION:6\n#EXTINF:9.6,\nseg.ts\n";
        assert!(HlsMedia6::parse(bad).is_err());
        // Missing target duration is rejected.
        let bad = "#EXTM3U\n#EXTINF:6.0,\nseg.ts\n";
        assert!(HlsMedia6::parse(bad).is_err());
    }

    #[test]
    fn audio_session_validation_and_interruptions() {
        let mut session = AudioSession6::new(true);
        // defaultToSpeaker outside playAndRecord fails.
        let mut options = AudioOptions6::default();
        options.default_to_speaker = true;
        assert!(session.set_category(AudioCategory6::Playback, options).is_err());
        // duckOthers without mixWithOthers fails outside Ambient.
        let mut options = AudioOptions6::default();
        options.duck_others = true;
        assert!(session.set_category(AudioCategory6::Playback, options).is_err());
        options.mix_with_others = true;
        session.set_category(AudioCategory6::Playback, options).unwrap();
        // soloAmbient cannot mix.
        assert!(session.set_category(AudioCategory6::SoloAmbient, options).is_err());

        session.set_active(true).unwrap();
        session.set_playing(true).unwrap();
        session.begin_interruption();
        assert!(!session.playing);
        assert!(session.set_playing(true).is_err());
        assert!(session.end_interruption(true));
        assert!(!session.end_interruption(false) || session.active);
        session.begin_interruption();
        assert!(!session.end_interruption(false));

        // No input: recording categories fail.
        let mut no_input = AudioSession6::new(false);
        assert!(no_input
            .set_category(AudioCategory6::Record, AudioOptions6::default())
            .is_err());
    }

    #[test]
    fn audio_session_route_changes() {
        let mut session = AudioSession6::new(true);
        session
            .set_category(AudioCategory6::Playback, AudioOptions6::default())
            .unwrap();
        session.set_active(true).unwrap();
        session.set_playing(true).unwrap();
        // Headphones plugged in: continue.
        let advice = session.route_change(
            RouteChangeReason6::NewDeviceAvailable,
            vec!["headphones".to_string()],
        );
        assert_eq!(advice, RouteAdvice6::Continue);
        // Headphones unplugged mid-playback: pause.
        let advice = session.route_change(
            RouteChangeReason6::OldDeviceUnavailable,
            vec!["speaker".to_string()],
        );
        assert_eq!(advice, RouteAdvice6::PausePlayback);
        assert!(!session.playing);
        // No suitable route: deactivate.
        let advice = session.route_change(
            RouteChangeReason6::NoSuitableRouteForCategory,
            vec![],
        );
        assert_eq!(advice, RouteAdvice6::Deactivate);
        assert!(!session.active);

        // Ducking hints only with duckOthers.
        let mut ducking = AudioSession6::new(true);
        let mut options = AudioOptions6::default();
        options.mix_with_others = true;
        options.duck_others = true;
        ducking.set_category(AudioCategory6::Playback, options).unwrap();
        assert_eq!(ducking.secondary_audio_hint(true), HintAdvice6::Duck);
        assert_eq!(ducking.secondary_audio_hint(false), HintAdvice6::Unduck);
        assert_eq!(session.secondary_audio_hint(true), HintAdvice6::None);
    }

    fn composition() -> VideoComposition6 {
        let mut fade_layer = LayerInstruction6::new(1);
        fade_layer.opacity_ramps.push(OpacityRamp6 {
            range: TimeRange6::new(0.0, 2.0).unwrap(),
            start_opacity: 0.0,
            end_opacity: 1.0,
        });
        fade_layer.opacity_ramps.push(OpacityRamp6 {
            range: TimeRange6::new(8.0, 2.0).unwrap(),
            start_opacity: 1.0,
            end_opacity: 0.0,
        });
        let mut move_layer = LayerInstruction6::new(2);
        move_layer.transform_ramps.push(TransformRamp6 {
            range: TimeRange6::new(0.0, 10.0).unwrap(),
            start: Transform6::identity(),
            end: Transform6 {
                tx: 100.0,
                ..Transform6::identity()
            },
        });
        VideoComposition6 {
            render_width: 1920,
            render_height: 1080,
            frame_duration: 1.0 / 30.0,
            instructions: vec![CompositionInstruction6 {
                range: TimeRange6::new(0.0, 10.0).unwrap(),
                layer_instructions: vec![fade_layer, move_layer],
                background_color: [0.0, 0.0, 0.0, 1.0],
            }],
        }
    }

    #[test]
    fn composition_ramps_and_frame_plan() {
        let composition = composition();
        composition.validate().unwrap();
        assert_eq!(composition.duration(), 10.0);

        let plan = composition.frame_plan(1.0).unwrap();
        assert_eq!(plan.layers[0].opacity, 0.5);
        assert_eq!(plan.layers[1].opacity, 1.0);
        assert_eq!(plan.layers[1].transform.tx, 10.0);

        let plan = composition.frame_plan(5.0).unwrap();
        assert_eq!(plan.layers[0].opacity, 1.0);
        assert_eq!(plan.layers[1].transform.tx, 50.0);

        let plan = composition.frame_plan(9.0).unwrap();
        assert_eq!(plan.layers[0].opacity, 0.5);
        assert!(composition.frame_plan(10.0).is_none());
    }

    #[test]
    fn composition_validation_reports_gaps_and_overlaps() {
        let mut gapped = composition();
        gapped.instructions.push(CompositionInstruction6 {
            range: TimeRange6::new(11.0, 5.0).unwrap(),
            layer_instructions: Vec::new(),
            background_color: [0.0; 4],
        });
        let err = gapped.validate().unwrap_err();
        assert!(format!("{err:?}").contains("gap"));

        let mut overlapped = composition();
        overlapped.instructions.push(CompositionInstruction6 {
            range: TimeRange6::new(9.0, 5.0).unwrap(),
            layer_instructions: Vec::new(),
            background_color: [0.0; 4],
        });
        let err = overlapped.validate().unwrap_err();
        assert!(format!("{err:?}").contains("overlap"));

        let mut escaping = composition();
        escaping.instructions[0].layer_instructions[0]
            .opacity_ramps
            .push(OpacityRamp6 {
                range: TimeRange6::new(9.0, 2.0).unwrap(),
                start_opacity: 0.0,
                end_opacity: 1.0,
            });
        assert!(escaping.validate().is_err());
    }

    fn build_id3_6() -> Vec<u8> {
        fn frame(id: &str, payload: &[u8]) -> Vec<u8> {
            let mut out = Vec::new();
            out.extend_from_slice(id.as_bytes());
            let size = payload.len() as u32;
            out.extend_from_slice(&[
                ((size >> 21) & 0x7F) as u8,
                ((size >> 14) & 0x7F) as u8,
                ((size >> 7) & 0x7F) as u8,
                (size & 0x7F) as u8,
            ]);
            out.extend_from_slice(&[0, 0]);
            out.extend_from_slice(payload);
            out
        }
        let mut body: Vec<u8> = Vec::new();
        let mut title = vec![3u8];
        title.extend_from_slice("Round Six".as_bytes());
        body.extend(frame("TIT2", &title));
        // UTF-16LE with BOM artist.
        let mut artist = vec![1u8, 0xFF, 0xFE];
        for unit in "Spyboy".encode_utf16() {
            artist.extend_from_slice(&unit.to_le_bytes());
        }
        body.extend(frame("TPE1", &artist));
        // A long comment to exercise syncsafe sizes > 127.
        let mut comment = vec![3u8];
        comment.extend_from_slice(b"eng");
        comment.push(0);
        comment.extend(std::iter::repeat(b'x').take(200));
        body.extend(frame("COMM", &comment));
        body.extend(std::iter::repeat(0u8).take(16)); // padding
        let size = body.len() as u32;
        let mut out = Vec::new();
        out.extend_from_slice(b"ID3");
        out.extend_from_slice(&[4, 0, 0]);
        out.extend_from_slice(&[
            ((size >> 21) & 0x7F) as u8,
            ((size >> 14) & 0x7F) as u8,
            ((size >> 7) & 0x7F) as u8,
            (size & 0x7F) as u8,
        ]);
        out.extend_from_slice(&body);
        out
    }

    #[test]
    fn id3_parses_text_frames() {
        let tag = parse_id3_6(&build_id3_6()).unwrap();
        assert_eq!(tag.version_major, 4);
        assert_eq!(tag.frames.len(), 3);
        assert_eq!(tag.text_frame("TIT2"), Some("Round Six"));
        assert_eq!(tag.text_frame("TPE1"), Some("Spyboy"));
        assert_eq!(tag.text_frame("COMM").map(|s| s.len()), Some(200));
        assert!(parse_id3_6(b"not a tag").is_err());
        let mut truncated = build_id3_6();
        truncated.truncate(12);
        assert!(parse_id3_6(&truncated).is_err());
    }

    #[test]
    fn timed_metadata_lookup() {
        let tag = parse_id3_6(&build_id3_6()).unwrap();
        let group = metadata_from_id3_6(&tag, TimeRange6::new(0.0, 30.0).unwrap());
        assert_eq!(group.items.len(), 3);
        let mut timed = TimedMetadata6::default();
        timed.groups.push(group);
        timed.groups.push(MetadataGroup6 {
            range: TimeRange6::new(30.0, 30.0).unwrap(),
            items: vec![MetadataItem6 {
                key: "chapter".to_string(),
                value: "Second".to_string(),
            }],
        });
        let at_start = timed.items_at(0.0);
        assert!(at_start.iter().any(|i| i.key == "title"));
        let at_boundary = timed.items_at(30.0);
        assert_eq!(at_boundary.len(), 1);
        assert_eq!(at_boundary[0].value, "Second");
        assert!(timed.items_at(60.0).is_empty());
        assert_eq!(
            timed
                .groups_overlapping(TimeRange6::new(25.0, 10.0).unwrap())
                .len(),
            2
        );
    }
}
