//! Round 9: low-latency HLS partial segments, AVAssetWriter
//! input pacing, audio tap processing chains, and sample
//! buffer timing adjustment.

use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum Round9Error {
    InvalidLlHls(String),
    InvalidWriter(String),
    InvalidTap(String),
    InvalidTiming(String),
}

impl fmt::Display for Round9Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Round9Error::InvalidLlHls(m) => write!(f, "invalid ll-hls: {m}"),
            Round9Error::InvalidWriter(m) => write!(f, "invalid writer: {m}"),
            Round9Error::InvalidTap(m) => write!(f, "invalid tap: {m}"),
            Round9Error::InvalidTiming(m) => write!(f, "invalid timing: {m}"),
        }
    }
}

impl std::error::Error for Round9Error {}

pub type Round9Result<T> = Result<T, Round9Error>;

fn err_ll(msg: &str) -> Round9Error {
    Round9Error::InvalidLlHls(msg.to_string())
}

fn err_writer(msg: &str) -> Round9Error {
    Round9Error::InvalidWriter(msg.to_string())
}

fn err_tap(msg: &str) -> Round9Error {
    Round9Error::InvalidTap(msg.to_string())
}

fn err_timing(msg: &str) -> Round9Error {
    Round9Error::InvalidTiming(msg.to_string())
}

// ----------------------------------------------------------------
// Low-latency HLS (draft-pantos-hls-rfc8216bis LL extensions)
// ----------------------------------------------------------------

/// One EXT-X-PART partial segment.
#[derive(Debug, Clone, PartialEq)]
pub struct LlPart9 {
    pub duration: f64,
    pub uri: String,
    pub independent: bool,
    pub gap: bool,
    /// (length, offset) from BYTERANGE.
    pub byte_range: Option<(u64, Option<u64>)>,
}

/// One media segment, complete or still receiving parts.
#[derive(Debug, Clone, PartialEq)]
pub struct LlSegment9 {
    pub sequence: u64,
    /// Full segment duration; 0 while incomplete.
    pub duration: f64,
    pub uri: Option<String>,
    pub parts: Vec<LlPart9>,
    pub complete: bool,
    pub discontinuity: bool,
}

impl LlSegment9 {
    /// Duration covered so far (parts sum while incomplete).
    pub fn covered_duration9(&self) -> f64 {
        if self.complete {
            self.duration
        } else {
            self.parts.iter().map(|p| p.duration).sum()
        }
    }
}

/// EXT-X-SERVER-CONTROL values.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ServerControl9 {
    pub can_block_reload: bool,
    pub part_hold_back: Option<f64>,
    pub can_skip_until: Option<f64>,
}

/// EXT-X-PRELOAD-HINT for the next part.
#[derive(Debug, Clone, PartialEq)]
pub struct PreloadHint9 {
    pub uri: String,
    pub byte_range_start: Option<u64>,
    pub byte_range_length: Option<u64>,
}

/// EXT-X-RENDITION-REPORT for a companion rendition.
#[derive(Debug, Clone, PartialEq)]
pub struct RenditionReport9 {
    pub uri: String,
    pub last_msn: Option<u64>,
    pub last_part: Option<u32>,
}

/// A parsed low-latency media playlist.
#[derive(Debug, Clone, PartialEq)]
pub struct LlMedia9 {
    pub version: u32,
    pub target_duration: u32,
    pub part_target: Option<f64>,
    pub media_sequence: u64,
    pub server_control: ServerControl9,
    pub segments: Vec<LlSegment9>,
    pub preload_hint: Option<PreloadHint9>,
    pub rendition_reports: Vec<RenditionReport9>,
    /// EXT-X-SKIP count in a delta update.
    pub skipped_segments: u64,
    pub endlist: bool,
}

fn parse_attrs9(text: &str) -> Vec<(String, String)> {
    let mut attrs = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut parts: Vec<String> = Vec::new();
    for c in text.chars() {
        match c {
            '"' => {
                in_quotes = !in_quotes;
                current.push(c);
            }
            ',' if !in_quotes => {
                parts.push(std::mem::take(&mut current));
            }
            _ => current.push(c),
        }
    }
    if !current.is_empty() {
        parts.push(current);
    }
    for part in parts {
        if let Some((key, value)) = part.split_once('=') {
            attrs.push((
                key.trim().to_string(),
                value.trim().trim_matches('"').to_string(),
            ));
        }
    }
    attrs
}

fn attr9<'a>(attrs: &'a [(String, String)], key: &str) -> Option<&'a str> {
    attrs.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

fn parse_byte_range9(text: &str) -> Round9Result<(u64, Option<u64>)> {
    let (len, offset) = match text.split_once('@') {
        Some((l, o)) => (
            l.parse::<u64>()
                .map_err(|_| err_ll("bad BYTERANGE length"))?,
            Some(
                o.parse::<u64>()
                    .map_err(|_| err_ll("bad BYTERANGE offset"))?,
            ),
        ),
        None => (
            text.parse::<u64>()
                .map_err(|_| err_ll("bad BYTERANGE length"))?,
            None,
        ),
    };
    Ok((len, offset))
}

/// Parse a low-latency media playlist.
pub fn parse_ll_media9(text: &str) -> Round9Result<LlMedia9> {
    let mut lines = text.lines();
    match lines.next() {
        Some(first) if first.trim() == "#EXTM3U" => {}
        _ => return Err(err_ll("playlist does not start with #EXTM3U")),
    }
    let mut media = LlMedia9 {
        version: 0,
        target_duration: 0,
        part_target: None,
        media_sequence: 0,
        server_control: ServerControl9 {
            can_block_reload: false,
            part_hold_back: None,
            can_skip_until: None,
        },
        segments: Vec::new(),
        preload_hint: None,
        rendition_reports: Vec::new(),
        skipped_segments: 0,
        endlist: false,
    };
    let mut pending_duration: Option<f64> = None;
    let mut pending_discontinuity = false;
    let mut current: Option<LlSegment9> = None;
    let mut saw_target = false;

    // Segment sequences are assigned after parsing: listed
    // segments start at media_sequence + skipped_segments
    // (in a delta update the skipped segments precede the
    // listed ones).
    let ensure_current = |current: &mut Option<LlSegment9>, discontinuity: &mut bool| {
        if current.is_none() {
            *current = Some(LlSegment9 {
                sequence: 0,
                duration: 0.0,
                uri: None,
                parts: Vec::new(),
                complete: false,
                discontinuity: *discontinuity,
            });
            *discontinuity = false;
        }
    };

    for raw_line in lines {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("#EXT-X-VERSION:") {
            media.version = rest
                .trim()
                .parse()
                .map_err(|_| err_ll("bad EXT-X-VERSION"))?;
        } else if let Some(rest) = line.strip_prefix("#EXT-X-TARGETDURATION:") {
            media.target_duration = rest
                .trim()
                .parse()
                .map_err(|_| err_ll("bad EXT-X-TARGETDURATION"))?;
            saw_target = true;
        } else if let Some(rest) = line.strip_prefix("#EXT-X-MEDIA-SEQUENCE:") {
            media.media_sequence = rest
                .trim()
                .parse()
                .map_err(|_| err_ll("bad EXT-X-MEDIA-SEQUENCE"))?;
        } else if let Some(rest) = line.strip_prefix("#EXT-X-PART-INF:") {
            let attrs = parse_attrs9(rest);
            let target = attr9(&attrs, "PART-TARGET")
                .ok_or_else(|| err_ll("EXT-X-PART-INF without PART-TARGET"))?;
            media.part_target = Some(
                target
                    .parse()
                    .map_err(|_| err_ll("bad PART-TARGET"))?,
            );
        } else if let Some(rest) = line.strip_prefix("#EXT-X-SERVER-CONTROL:") {
            let attrs = parse_attrs9(rest);
            media.server_control.can_block_reload =
                attr9(&attrs, "CAN-BLOCK-RELOAD") == Some("YES");
            if let Some(v) = attr9(&attrs, "PART-HOLD-BACK") {
                media.server_control.part_hold_back =
                    Some(v.parse().map_err(|_| err_ll("bad PART-HOLD-BACK"))?);
            }
            if let Some(v) = attr9(&attrs, "CAN-SKIP-UNTIL") {
                media.server_control.can_skip_until =
                    Some(v.parse().map_err(|_| err_ll("bad CAN-SKIP-UNTIL"))?);
            }
        } else if let Some(rest) = line.strip_prefix("#EXT-X-SKIP:") {
            let attrs = parse_attrs9(rest);
            let skipped = attr9(&attrs, "SKIPPED-SEGMENTS")
                .ok_or_else(|| err_ll("EXT-X-SKIP without SKIPPED-SEGMENTS"))?;
            media.skipped_segments = skipped
                .parse()
                .map_err(|_| err_ll("bad SKIPPED-SEGMENTS"))?;
        } else if let Some(rest) = line.strip_prefix("#EXT-X-PART:") {
            let attrs = parse_attrs9(rest);
            let duration: f64 = attr9(&attrs, "DURATION")
                .ok_or_else(|| err_ll("EXT-X-PART without DURATION"))?
                .parse()
                .map_err(|_| err_ll("bad part DURATION"))?;
            if duration <= 0.0 {
                return Err(err_ll("part duration is not positive"));
            }
            let uri = attr9(&attrs, "URI")
                .ok_or_else(|| err_ll("EXT-X-PART without URI"))?
                .to_string();
            let byte_range = match attr9(&attrs, "BYTERANGE") {
                Some(v) => Some(parse_byte_range9(v)?),
                None => None,
            };
            ensure_current(&mut current, &mut pending_discontinuity);
            current.as_mut().unwrap().parts.push(LlPart9 {
                duration,
                uri,
                independent: attr9(&attrs, "INDEPENDENT") == Some("YES"),
                gap: attr9(&attrs, "GAP") == Some("YES"),
                byte_range,
            });
        } else if let Some(rest) = line.strip_prefix("#EXT-X-PRELOAD-HINT:") {
            let attrs = parse_attrs9(rest);
            let uri = attr9(&attrs, "URI")
                .ok_or_else(|| err_ll("EXT-X-PRELOAD-HINT without URI"))?
                .to_string();
            media.preload_hint = Some(PreloadHint9 {
                uri,
                byte_range_start: attr9(&attrs, "BYTERANGE-START")
                    .map(|v| v.parse().map_err(|_| err_ll("bad BYTERANGE-START")))
                    .transpose()?,
                byte_range_length: attr9(&attrs, "BYTERANGE-LENGTH")
                    .map(|v| v.parse().map_err(|_| err_ll("bad BYTERANGE-LENGTH")))
                    .transpose()?,
            });
        } else if let Some(rest) = line.strip_prefix("#EXT-X-RENDITION-REPORT:") {
            let attrs = parse_attrs9(rest);
            let uri = attr9(&attrs, "URI")
                .ok_or_else(|| err_ll("EXT-X-RENDITION-REPORT without URI"))?
                .to_string();
            media.rendition_reports.push(RenditionReport9 {
                uri,
                last_msn: attr9(&attrs, "LAST-MSN")
                    .map(|v| v.parse().map_err(|_| err_ll("bad LAST-MSN")))
                    .transpose()?,
                last_part: attr9(&attrs, "LAST-PART")
                    .map(|v| v.parse().map_err(|_| err_ll("bad LAST-PART")))
                    .transpose()?,
            });
        } else if line == "#EXT-X-DISCONTINUITY" {
            pending_discontinuity = true;
        } else if line == "#EXT-X-ENDLIST" {
            media.endlist = true;
        } else if let Some(rest) = line.strip_prefix("#EXTINF:") {
            let dur_text = rest.split(',').next().unwrap_or("");
            pending_duration = Some(
                dur_text
                    .trim()
                    .parse()
                    .map_err(|_| err_ll("bad EXTINF duration"))?,
            );
        } else if line.starts_with('#') {
            // Other tags are ignored.
        } else {
            // Segment URI: completes the current segment.
            let duration = pending_duration
                .take()
                .ok_or_else(|| err_ll("segment URI without EXTINF"))?;
            ensure_current(&mut current, &mut pending_discontinuity);
            let mut segment = current.take().unwrap();
            segment.duration = duration;
            segment.uri = Some(line.to_string());
            segment.complete = true;
            media.segments.push(segment);
        }
    }
    if let Some(segment) = current.take() {
        media.segments.push(segment);
    }
    if !saw_target {
        return Err(err_ll("missing EXT-X-TARGETDURATION"));
    }
    let has_parts = media.segments.iter().any(|s| !s.parts.is_empty());
    if has_parts && media.part_target.is_none() {
        return Err(err_ll("parts present without EXT-X-PART-INF"));
    }
    if media.skipped_segments > 0 && media.server_control.can_skip_until.is_none() {
        return Err(err_ll("EXT-X-SKIP without CAN-SKIP-UNTIL"));
    }
    let first_sequence = media.media_sequence + media.skipped_segments;
    for (index, segment) in media.segments.iter_mut().enumerate() {
        segment.sequence = first_sequence + index as u64;
    }
    Ok(media)
}

impl LlMedia9 {
    /// Total covered duration: complete segments plus the
    /// parts of the in-progress segment.
    pub fn total_duration9(&self) -> f64 {
        self.segments.iter().map(|s| s.covered_duration9()).sum()
    }

    /// Hold-back from the live edge: PART-HOLD-BACK, else
    /// three part targets, else three target durations.
    pub fn hold_back9(&self) -> f64 {
        if let Some(hold) = self.server_control.part_hold_back {
            return hold;
        }
        if let Some(part_target) = self.part_target {
            return 3.0 * part_target;
        }
        3.0 * self.target_duration as f64
    }

    /// Playback position of the live edge.
    pub fn live_edge9(&self) -> f64 {
        (self.total_duration9() - self.hold_back9()).max(0.0)
    }

    pub fn last_msn9(&self) -> Option<u64> {
        self.segments.last().map(|s| s.sequence)
    }

    /// Index of the last part of the last segment.
    pub fn last_part_index9(&self) -> Option<u32> {
        self.segments
            .last()
            .filter(|s| !s.parts.is_empty())
            .map(|s| (s.parts.len() - 1) as u32)
    }

    /// Whether a blocking reload for `_HLS_msn` (and
    /// `_HLS_part`) can be answered from this playlist.
    pub fn blocking_reload_satisfied9(&self, msn: u64, part: Option<u32>) -> bool {
        let Some(last) = self.segments.last() else {
            return false;
        };
        if msn < last.sequence {
            return true;
        }
        if msn > last.sequence {
            return false;
        }
        if last.complete {
            return true;
        }
        match part {
            Some(p) => (p as usize) < last.parts.len(),
            None => false,
        }
    }
}

/// Merge a delta update (EXT-X-SKIP) into the previous
/// playlist: skipped segments drop off the front, delta
/// segments append, server control and hints come from the
/// delta.
pub fn apply_delta9(previous: &LlMedia9, delta: &LlMedia9) -> Round9Result<LlMedia9> {
    let skipped = delta.skipped_segments as usize;
    if skipped > previous.segments.len() {
        return Err(err_ll("delta skips more segments than the playlist holds"));
    }
    let expected_msn = previous.media_sequence + delta.skipped_segments;
    if delta.media_sequence != expected_msn {
        return Err(err_ll(&format!(
            "delta media sequence {} != expected {expected_msn}",
            delta.media_sequence
        )));
    }
    let mut merged = delta.clone();
    let mut segments: Vec<LlSegment9> = previous.segments[skipped..].to_vec();
    // The delta's first segment may complete the previous
    // playlist's in-progress segment.
    if let (Some(last_prev), Some(first_delta)) = (segments.last_mut(), delta.segments.first()) {
        if !last_prev.complete && last_prev.sequence == first_delta.sequence {
            *last_prev = first_delta.clone();
            segments.extend(delta.segments[1..].iter().cloned());
        } else {
            segments.extend(delta.segments.iter().cloned());
        }
    } else {
        segments.extend(delta.segments.iter().cloned());
    }
    merged.segments = segments;
    merged.skipped_segments = 0;
    Ok(merged)
}

// ----------------------------------------------------------------
// AVAssetWriter input pacing
// ----------------------------------------------------------------

/// One writer input's append state.
#[derive(Debug, Clone, PartialEq)]
pub struct WriterInput9 {
    pub name: String,
    /// Media time covered so far (end of last sample).
    pub appended_until: f64,
    pub last_pts: Option<f64>,
    pub finished: bool,
    pub samples: u64,
}

/// Whether an append was accepted or must wait.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PacingDecision9 {
    Accepted,
    NotReady { wait_for: usize },
}

/// Interleaving writer pacing: an input is ready for more
/// media data while its covered time stays within
/// `lead_limit` seconds of the slowest unfinished input.
#[derive(Debug, Clone, PartialEq)]
pub struct WriterPacing9 {
    pub inputs: Vec<WriterInput9>,
    pub lead_limit: f64,
}

impl WriterPacing9 {
    pub fn new9(names: &[&str], lead_limit: f64) -> Round9Result<WriterPacing9> {
        if names.is_empty() {
            return Err(err_writer("writer needs at least one input"));
        }
        if lead_limit < 0.0 || !lead_limit.is_finite() {
            return Err(err_writer("lead limit must be finite and non-negative"));
        }
        Ok(WriterPacing9 {
            inputs: names
                .iter()
                .map(|name| WriterInput9 {
                    name: name.to_string(),
                    appended_until: 0.0,
                    last_pts: None,
                    finished: false,
                    samples: 0,
                })
                .collect(),
            lead_limit,
        })
    }

    fn slowest9(&self) -> Option<usize> {
        self.inputs
            .iter()
            .enumerate()
            .filter(|(_, input)| !input.finished)
            .min_by(|a, b| a.1.appended_until.total_cmp(&b.1.appended_until))
            .map(|(i, _)| i)
    }

    /// `isReadyForMoreMediaData` for one input.
    pub fn is_ready9(&self, input: usize) -> bool {
        let Some(state) = self.inputs.get(input) else {
            return false;
        };
        if state.finished {
            return false;
        }
        match self.slowest9() {
            Some(slowest) => {
                state.appended_until <= self.inputs[slowest].appended_until + self.lead_limit
            }
            None => false,
        }
    }

    /// Append one sample. Out-of-order presentation times
    /// are refused; a not-ready input returns the input it
    /// must wait for.
    pub fn append9(
        &mut self,
        input: usize,
        pts: f64,
        duration: f64,
    ) -> Round9Result<PacingDecision9> {
        if input >= self.inputs.len() {
            return Err(err_writer("input index out of range"));
        }
        if duration <= 0.0 || !duration.is_finite() || !pts.is_finite() {
            return Err(err_writer("sample timing must be finite, duration positive"));
        }
        if self.inputs[input].finished {
            return Err(err_writer("append to a finished input"));
        }
        if let Some(last) = self.inputs[input].last_pts {
            if pts < last {
                return Err(err_writer("sample presentation times decrease"));
            }
        }
        if !self.is_ready9(input) {
            let wait_for = self.slowest9().unwrap_or(input);
            return Ok(PacingDecision9::NotReady { wait_for });
        }
        let state = &mut self.inputs[input];
        state.last_pts = Some(pts);
        state.appended_until = state.appended_until.max(pts + duration);
        state.samples += 1;
        Ok(PacingDecision9::Accepted)
    }

    pub fn finish_input9(&mut self, input: usize) -> Round9Result<()> {
        let state = self
            .inputs
            .get_mut(input)
            .ok_or_else(|| err_writer("input index out of range"))?;
        state.finished = true;
        Ok(())
    }

    /// The input that should be fed next (slowest first).
    pub fn next_input9(&self) -> Option<usize> {
        self.slowest9()
    }

    pub fn all_finished9(&self) -> bool {
        self.inputs.iter().all(|input| input.finished)
    }

    /// Spread between fastest and slowest unfinished inputs.
    pub fn interleave_span9(&self) -> f64 {
        let mut min = f64::INFINITY;
        let mut max = f64::NEG_INFINITY;
        for input in self.inputs.iter().filter(|i| !i.finished) {
            min = min.min(input.appended_until);
            max = max.max(input.appended_until);
        }
        if min == f64::INFINITY {
            0.0
        } else {
            max - min
        }
    }
}

// ----------------------------------------------------------------
// Audio tap processing chain
// ----------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioFormat9 {
    pub sample_rate: u32,
    pub channels: u32,
}

/// One tap's processing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TapKind9 {
    Gain(f32),
    Invert,
    /// Average a stereo pair to mono.
    MonoMix,
    /// Swap left and right.
    ChannelSwap,
    /// DC-blocking high-pass with pole R (0..1):
    /// y[n] = x[n] - x[n-1] + R*y[n-1].
    DcBlock(f32),
}

#[derive(Debug, Clone, PartialEq)]
pub struct AudioTap9 {
    pub name: String,
    pub kind: TapKind9,
    pub bypassed: bool,
}

impl AudioTap9 {
    pub fn new(name: &str, kind: TapKind9) -> AudioTap9 {
        AudioTap9 {
            name: name.to_string(),
            kind,
            bypassed: false,
        }
    }
}

/// Statistics from one chain run.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TapStats9 {
    pub frames_in: u64,
    pub frames_out: u64,
    pub clipped: u64,
    pub peak: f32,
}

/// An MTAudioProcessingTap-style chain: buffers flow
/// through taps in order; MonoMix changes the channel
/// count for downstream taps.
#[derive(Debug, Clone, PartialEq)]
pub struct AudioTapChain9 {
    pub taps: Vec<AudioTap9>,
    pub input_format: AudioFormat9,
    dc_state: Vec<Vec<(f32, f32)>>,
}

impl AudioTapChain9 {
    pub fn new9(taps: Vec<AudioTap9>, input_format: AudioFormat9) -> AudioTapChain9 {
        let dc_state = taps.iter().map(|_| Vec::new()).collect();
        AudioTapChain9 {
            taps,
            input_format,
            dc_state,
        }
    }

    fn channels_through9(&self, upto: usize) -> u32 {
        let mut channels = self.input_format.channels;
        for tap in &self.taps[..upto] {
            if !tap.bypassed && tap.kind == TapKind9::MonoMix {
                channels = 1;
            }
        }
        channels
    }

    pub fn output_format9(&self) -> AudioFormat9 {
        AudioFormat9 {
            sample_rate: self.input_format.sample_rate,
            channels: self.channels_through9(self.taps.len()),
        }
    }

    pub fn validate9(&self) -> Round9Result<()> {
        if self.input_format.channels == 0 || self.input_format.sample_rate == 0 {
            return Err(err_tap("input format is empty"));
        }
        for (i, tap) in self.taps.iter().enumerate() {
            let channels = self.channels_through9(i);
            match tap.kind {
                TapKind9::MonoMix | TapKind9::ChannelSwap => {
                    if channels != 2 {
                        return Err(err_tap(&format!(
                            "tap {} needs 2 channels, chain has {channels}",
                            tap.name
                        )));
                    }
                }
                TapKind9::DcBlock(r) => {
                    if !(0.0..1.0).contains(&r) {
                        return Err(err_tap(&format!("tap {} pole outside 0..1", tap.name)));
                    }
                }
                TapKind9::Gain(g) => {
                    if !g.is_finite() {
                        return Err(err_tap(&format!("tap {} gain is not finite", tap.name)));
                    }
                }
                TapKind9::Invert => {}
            }
        }
        Ok(())
    }

    /// Process one interleaved buffer through the chain.
    pub fn process9(&mut self, samples: &[f32]) -> Round9Result<(Vec<f32>, TapStats9)> {
        self.validate9()?;
        let in_channels = self.input_format.channels as usize;
        if samples.len() % in_channels != 0 {
            return Err(err_tap("buffer is not a whole number of frames"));
        }
        let frames_in = (samples.len() / in_channels) as u64;
        let mut current: Vec<f32> = samples.to_vec();
        let mut channels = in_channels;
        for (index, tap) in self.taps.iter().enumerate() {
            if tap.bypassed {
                continue;
            }
            match tap.kind {
                TapKind9::Gain(g) => {
                    for value in current.iter_mut() {
                        *value *= g;
                    }
                }
                TapKind9::Invert => {
                    for value in current.iter_mut() {
                        *value = -*value;
                    }
                }
                TapKind9::MonoMix => {
                    let mut mixed = Vec::with_capacity(current.len() / 2);
                    for pair in current.chunks_exact(2) {
                        mixed.push((pair[0] + pair[1]) / 2.0);
                    }
                    current = mixed;
                    channels = 1;
                }
                TapKind9::ChannelSwap => {
                    for pair in current.chunks_exact_mut(2) {
                        pair.swap(0, 1);
                    }
                }
                TapKind9::DcBlock(r) => {
                    let state = &mut self.dc_state[index];
                    if state.len() < channels {
                        state.resize(channels, (0.0, 0.0));
                    }
                    for frame in current.chunks_exact_mut(channels) {
                        for (ch, value) in frame.iter_mut().enumerate() {
                            let (prev_x, prev_y) = state[ch];
                            let y = *value - prev_x + r * prev_y;
                            state[ch] = (*value, y);
                            *value = y;
                        }
                    }
                }
            }
        }
        let mut clipped = 0u64;
        let mut peak = 0.0f32;
        for value in &current {
            if value.abs() > 1.0 {
                clipped += 1;
            }
            peak = peak.max(value.abs());
        }
        let frames_out = (current.len() / channels.max(1)) as u64;
        Ok((
            current,
            TapStats9 {
                frames_in,
                frames_out,
                clipped,
                peak,
            },
        ))
    }
}

// ----------------------------------------------------------------
// Sample buffer timing adjustment
// ----------------------------------------------------------------

/// CMSampleBuffer timing for one sample (timescale units).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SampleTiming9 {
    pub pts: i64,
    pub dts: i64,
    pub duration: i64,
}

fn scale_time9(value: i64, anchor: i64, num: i64, den: i64) -> i64 {
    let delta = value - anchor;
    // Round to nearest, halves away from zero.
    let scaled = if delta >= 0 {
        (delta * num + den / 2) / den
    } else {
        -((-delta * num + den / 2) / den)
    };
    anchor + scaled
}

/// Remap sample timing: `new = anchor + offset +
/// (t - anchor) * num/den` applied to pts and dts;
/// durations scale by num/den.
pub fn adjust_timing9(
    samples: &[SampleTiming9],
    anchor: i64,
    offset: i64,
    scale_num: i64,
    scale_den: i64,
) -> Round9Result<Vec<SampleTiming9>> {
    if scale_den <= 0 || scale_num <= 0 {
        return Err(err_timing("scale must be a positive ratio"));
    }
    Ok(samples
        .iter()
        .map(|s| SampleTiming9 {
            pts: scale_time9(s.pts, anchor, scale_num, scale_den) + offset,
            dts: scale_time9(s.dts, anchor, scale_num, scale_den) + offset,
            duration: {
                let scaled = (s.duration * scale_num + scale_den / 2) / scale_den;
                scaled.max(0)
            },
        })
        .collect())
}

/// Timing validation summary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimingReport9 {
    pub total_duration: i64,
    /// (sample index, gap length) where the next sample
    /// starts after this one ends.
    pub gaps: Vec<(usize, i64)>,
    /// (sample index, overlap length) where the next
    /// sample starts before this one ends.
    pub overlaps: Vec<(usize, i64)>,
    pub issues: Vec<String>,
}

/// Validate a sample timing sequence: pts strictly
/// increasing, dts not after pts, positive durations, and
/// gap/overlap accounting between consecutive samples.
pub fn validate_timing9(samples: &[SampleTiming9]) -> TimingReport9 {
    let mut report = TimingReport9 {
        total_duration: 0,
        gaps: Vec::new(),
        overlaps: Vec::new(),
        issues: Vec::new(),
    };
    if samples.is_empty() {
        return report;
    }
    for (i, sample) in samples.iter().enumerate() {
        if sample.duration <= 0 {
            report
                .issues
                .push(format!("sample {i} duration {} is not positive", sample.duration));
        }
        if sample.dts > sample.pts {
            report
                .issues
                .push(format!("sample {i} dts {} after pts {}", sample.dts, sample.pts));
        }
        if i > 0 {
            let prev = &samples[i - 1];
            if sample.pts <= prev.pts {
                report.issues.push(format!(
                    "sample {i} pts {} does not increase past {}",
                    sample.pts, prev.pts
                ));
            }
            if sample.dts < prev.dts {
                report.issues.push(format!(
                    "sample {i} dts {} decreases from {}",
                    sample.dts, prev.dts
                ));
            }
            let expected = prev.pts + prev.duration;
            if sample.pts > expected {
                report.gaps.push((i - 1, sample.pts - expected));
            } else if sample.pts < expected {
                report.overlaps.push((i - 1, expected - sample.pts));
            }
        }
    }
    let first = samples.first().unwrap();
    let last = samples.last().unwrap();
    report.total_duration = last.pts + last.duration - first.pts;
    report
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    const LL_PLAYLIST9: &str = "#EXTM3U\n#EXT-X-VERSION:9\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE:100\n#EXT-X-PART-INF:PART-TARGET=1.0\n#EXT-X-SERVER-CONTROL:CAN-BLOCK-RELOAD=YES,PART-HOLD-BACK=3.0,CAN-SKIP-UNTIL=12.0\n#EXTINF:4.0,\nseg100.m4s\n#EXT-X-PART:DURATION=1.0,URI=\"part101.0.m4s\",INDEPENDENT=YES\n#EXT-X-PART:DURATION=1.0,URI=\"part101.1.m4s\"\n#EXT-X-PART:DURATION=1.0,URI=\"part101.2.m4s\"\n#EXT-X-PART:DURATION=1.0,URI=\"part101.3.m4s\"\n#EXTINF:4.0,\nseg101.m4s\n#EXT-X-PART:DURATION=1.0,URI=\"part102.0.m4s\",INDEPENDENT=YES,BYTERANGE=\"1000@2000\"\n#EXT-X-PART:DURATION=1.0,URI=\"part102.1.m4s\"\n#EXT-X-PRELOAD-HINT:TYPE=PART,URI=\"part102.2.m4s\",BYTERANGE-START=3000\n#EXT-X-RENDITION-REPORT:URI=\"audio.m3u8\",LAST-MSN=102,LAST-PART=1\n";

    #[test]
    fn ll_parse_and_live_edge9() {
        let media = parse_ll_media9(LL_PLAYLIST9).unwrap();
        assert_eq!(media.version, 9);
        assert_eq!(media.part_target, Some(1.0));
        assert!(media.server_control.can_block_reload);
        assert_eq!(media.server_control.part_hold_back, Some(3.0));
        assert_eq!(media.server_control.can_skip_until, Some(12.0));
        assert_eq!(media.segments.len(), 3);
        assert_eq!(media.segments[0].sequence, 100);
        assert!(media.segments[0].complete);
        assert_eq!(media.segments[1].parts.len(), 4);
        assert!(media.segments[1].complete);
        assert!(!media.segments[2].complete);
        assert_eq!(media.segments[2].parts[0].byte_range, Some((1000, Some(2000))));
        assert_eq!(media.last_msn9(), Some(102));
        assert_eq!(media.last_part_index9(), Some(1));
        // 4 + 4 + 2 covered; hold-back 3 -> live edge 7.
        assert_eq!(media.total_duration9(), 10.0);
        assert_eq!(media.live_edge9(), 7.0);
        assert_eq!(media.preload_hint.as_ref().unwrap().uri, "part102.2.m4s");
        assert_eq!(media.preload_hint.as_ref().unwrap().byte_range_start, Some(3000));
        assert_eq!(media.rendition_reports[0].last_part, Some(1));
    }

    #[test]
    fn ll_blocking_reload9() {
        let media = parse_ll_media9(LL_PLAYLIST9).unwrap();
        assert!(media.blocking_reload_satisfied9(101, None));
        assert!(media.blocking_reload_satisfied9(102, Some(0)));
        assert!(media.blocking_reload_satisfied9(102, Some(1)));
        assert!(!media.blocking_reload_satisfied9(102, Some(2)));
        assert!(!media.blocking_reload_satisfied9(102, None));
        assert!(!media.blocking_reload_satisfied9(103, Some(0)));
    }

    #[test]
    fn ll_delta_apply9() {
        let previous = parse_ll_media9(LL_PLAYLIST9).unwrap();
        let delta_text = "#EXTM3U\n#EXT-X-VERSION:9\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE:101\n#EXT-X-PART-INF:PART-TARGET=1.0\n#EXT-X-SERVER-CONTROL:CAN-BLOCK-RELOAD=YES,PART-HOLD-BACK=3.0,CAN-SKIP-UNTIL=12.0\n#EXT-X-SKIP:SKIPPED-SEGMENTS=1\n#EXT-X-PART:DURATION=1.0,URI=\"part102.0.m4s\",INDEPENDENT=YES\n#EXT-X-PART:DURATION=1.0,URI=\"part102.1.m4s\"\n#EXT-X-PART:DURATION=1.0,URI=\"part102.2.m4s\"\n#EXT-X-PART:DURATION=1.0,URI=\"part102.3.m4s\"\n#EXTINF:4.0,\nseg102.m4s\n#EXT-X-PART:DURATION=1.0,URI=\"part103.0.m4s\",INDEPENDENT=YES\n";
        let delta = parse_ll_media9(delta_text).unwrap();
        assert_eq!(delta.skipped_segments, 1);
        let merged = apply_delta9(&previous, &delta).unwrap();
        assert_eq!(merged.segments.len(), 3);
        assert_eq!(merged.segments[0].sequence, 101);
        assert_eq!(merged.segments[1].sequence, 102);
        assert!(merged.segments[1].complete);
        assert_eq!(merged.segments[2].sequence, 103);
        assert_eq!(merged.skipped_segments, 0);
        // Wrong media sequence in the delta is refused.
        let bad = delta_text.replace("MEDIA-SEQUENCE:101", "MEDIA-SEQUENCE:102");
        let bad = parse_ll_media9(&bad).unwrap();
        assert!(apply_delta9(&previous, &bad).is_err());
    }

    #[test]
    fn ll_errors9() {
        assert!(parse_ll_media9("not a playlist").is_err());
        let no_target = "#EXTM3U\n#EXTINF:4.0,\nseg.m4s\n";
        assert!(parse_ll_media9(no_target).is_err());
        let parts_no_inf =
            "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXT-X-PART:DURATION=1.0,URI=\"p.m4s\"\n";
        assert!(parse_ll_media9(parts_no_inf).is_err());
        let skip_no_control =
            "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXT-X-SKIP:SKIPPED-SEGMENTS=2\n#EXTINF:4.0,\nseg.m4s\n";
        assert!(parse_ll_media9(skip_no_control).is_err());
        let bad_part = "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXT-X-PART-INF:PART-TARGET=1.0\n#EXT-X-PART:DURATION=0,URI=\"p.m4s\"\n";
        assert!(parse_ll_media9(bad_part).is_err());
    }

    #[test]
    fn writer_pacing9() {
        let mut writer = WriterPacing9::new9(&["video", "audio"], 1.0).unwrap();
        assert_eq!(writer.next_input9(), Some(0));
        // Video runs ahead by 1s chunks; lead limit 1.0.
        assert_eq!(writer.append9(0, 0.0, 1.0).unwrap(), PacingDecision9::Accepted);
        assert_eq!(writer.append9(0, 1.0, 1.0).unwrap(), PacingDecision9::Accepted);
        // Video at 2.0, audio at 0: video must wait for audio.
        assert_eq!(
            writer.append9(0, 2.0, 1.0).unwrap(),
            PacingDecision9::NotReady { wait_for: 1 }
        );
        assert!(!writer.is_ready9(0));
        assert!(writer.is_ready9(1));
        assert_eq!(writer.append9(1, 0.0, 1.0).unwrap(), PacingDecision9::Accepted);
        assert_eq!(writer.append9(1, 1.0, 1.0).unwrap(), PacingDecision9::Accepted);
        assert!(writer.is_ready9(0));
        assert_eq!(writer.interleave_span9(), 0.0);
        // Finishing audio unblocks video entirely.
        writer.finish_input9(1).unwrap();
        assert_eq!(writer.append9(0, 2.0, 1.0).unwrap(), PacingDecision9::Accepted);
        assert_eq!(writer.append9(0, 3.0, 1.0).unwrap(), PacingDecision9::Accepted);
        assert_eq!(writer.inputs[0].samples, 4);
        assert!(!writer.all_finished9());
        writer.finish_input9(0).unwrap();
        assert!(writer.all_finished9());
    }

    #[test]
    fn writer_pacing_errors9() {
        assert!(WriterPacing9::new9(&[], 1.0).is_err());
        assert!(WriterPacing9::new9(&["v"], -1.0).is_err());
        let mut writer = WriterPacing9::new9(&["v"], 0.5).unwrap();
        assert!(writer.append9(1, 0.0, 1.0).is_err());
        assert!(writer.append9(0, 0.0, 0.0).is_err());
        writer.append9(0, 1.0, 1.0).unwrap();
        assert!(writer.append9(0, 0.5, 1.0).is_err());
        writer.finish_input9(0).unwrap();
        assert!(writer.append9(0, 2.0, 1.0).is_err());
    }

    fn stereo9() -> AudioFormat9 {
        AudioFormat9 {
            sample_rate: 48000,
            channels: 2,
        }
    }

    #[test]
    fn tap_chain_gain_and_mono9() {
        let mut chain = AudioTapChain9::new9(
            vec![
                AudioTap9::new("gain", TapKind9::Gain(2.0)),
                AudioTap9::new("mono", TapKind9::MonoMix),
            ],
            stereo9(),
        );
        assert_eq!(chain.output_format9().channels, 1);
        let (out, stats) = chain.process9(&[0.25, -0.25, 0.75, 0.25]).unwrap();
        // Gain: [0.5,-0.5,1.5,0.5]; mono: [0.0, 1.0].
        assert_eq!(out, vec![0.0, 1.0]);
        assert_eq!(stats.frames_in, 2);
        assert_eq!(stats.frames_out, 2);
        assert_eq!(stats.clipped, 0);
        assert_eq!(stats.peak, 1.0);
    }

    #[test]
    fn tap_chain_swap_invert_clip9() {
        let mut chain = AudioTapChain9::new9(
            vec![
                AudioTap9::new("swap", TapKind9::ChannelSwap),
                AudioTap9::new("inv", TapKind9::Invert),
                AudioTap9::new("hot", TapKind9::Gain(4.0)),
            ],
            stereo9(),
        );
        let (out, stats) = chain.process9(&[0.5, -0.25]).unwrap();
        assert_eq!(out, vec![1.0, -2.0]);
        assert_eq!(stats.clipped, 1);
        assert_eq!(stats.peak, 2.0);
        // Bypassed taps pass through.
        chain.taps[1].bypassed = true;
        let (out, _) = chain.process9(&[0.5, -0.25]).unwrap();
        assert_eq!(out, vec![-1.0, 2.0]);
    }

    #[test]
    fn tap_chain_dc_block9() {
        let mut chain = AudioTapChain9::new9(
            vec![AudioTap9::new("dc", TapKind9::DcBlock(0.5))],
            AudioFormat9 {
                sample_rate: 48000,
                channels: 1,
            },
        );
        // Constant DC input decays: y = 1, 0.5, 0.25, ...
        let (out, _) = chain.process9(&[1.0, 1.0, 1.0, 1.0]).unwrap();
        assert_eq!(out, vec![1.0, 0.5, 0.25, 0.125]);
        // State persists across buffers.
        let (out, _) = chain.process9(&[1.0]).unwrap();
        assert_eq!(out, vec![0.0625]);
    }

    #[test]
    fn tap_chain_errors9() {
        let mut chain = AudioTapChain9::new9(
            vec![AudioTap9::new("mono", TapKind9::MonoMix)],
            AudioFormat9 {
                sample_rate: 48000,
                channels: 1,
            },
        );
        assert!(chain.process9(&[0.5]).is_err());
        let mut chain = AudioTapChain9::new9(vec![], stereo9());
        assert!(chain.process9(&[0.5]).is_err());
        let mut chain = AudioTapChain9::new9(
            vec![AudioTap9::new("dc", TapKind9::DcBlock(1.5))],
            stereo9(),
        );
        assert!(chain.validate9().is_err());
    }

    #[test]
    fn timing_adjust_and_validate9() {
        let samples = vec![
            SampleTiming9 { pts: 100, dts: 90, duration: 40 },
            SampleTiming9 { pts: 140, dts: 130, duration: 40 },
            SampleTiming9 { pts: 180, dts: 170, duration: 40 },
        ];
        let adjusted = adjust_timing9(&samples, 100, 1000, 1, 1).unwrap();
        assert_eq!(adjusted[0].pts, 1100);
        assert_eq!(adjusted[2].pts, 1180);
        // Half speed from the anchor.
        let adjusted = adjust_timing9(&samples, 100, 0, 1, 2).unwrap();
        assert_eq!(adjusted[1].pts, 120);
        assert_eq!(adjusted[1].duration, 20);
        let report = validate_timing9(&adjusted);
        assert!(report.issues.is_empty(), "{:?}", report.issues);
        assert_eq!(report.total_duration, 60);
        assert!(report.gaps.is_empty());
        assert!(adjust_timing9(&samples, 0, 0, 1, 0).is_err());
    }

    #[test]
    fn timing_gaps_overlaps_issues9() {
        let samples = vec![
            SampleTiming9 { pts: 0, dts: 0, duration: 40 },
            SampleTiming9 { pts: 60, dts: 55, duration: 40 },
            SampleTiming9 { pts: 90, dts: 95, duration: 40 },
            SampleTiming9 { pts: 90, dts: 85, duration: 0 },
        ];
        let report = validate_timing9(&samples);
        assert_eq!(report.gaps, vec![(0, 20)]);
        assert_eq!(report.overlaps, vec![(1, 10), (2, 40)]);
        assert!(report.issues.iter().any(|i| i.contains("dts 95 after pts")));
        assert!(report.issues.iter().any(|i| i.contains("does not increase")));
        assert!(report.issues.iter().any(|i| i.contains("not positive")));
        assert_eq!(report.total_duration, 90);
        assert_eq!(validate_timing9(&[]).total_duration, 0);
    }
}
