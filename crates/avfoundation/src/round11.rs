//! Round 11: asset reader output backpressure, HLS variant
//! bandwidth switching, audio session interruption handling,
//! and frame rate conversion cadence.

use std::collections::VecDeque;
use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum Round11Error {
    InvalidReader(String),
    InvalidVariantSwitch(String),
    InvalidAudioSession(String),
    InvalidCadence(String),
}

impl fmt::Display for Round11Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Round11Error::InvalidReader(m) => write!(f, "invalid reader: {m}"),
            Round11Error::InvalidVariantSwitch(m) => {
                write!(f, "invalid variant switch: {m}")
            }
            Round11Error::InvalidAudioSession(m) => {
                write!(f, "invalid audio session: {m}")
            }
            Round11Error::InvalidCadence(m) => {
                write!(f, "invalid cadence: {m}")
            }
        }
    }
}

impl std::error::Error for Round11Error {}

pub type Round11Result<T> = Result<T, Round11Error>;

fn err_reader(msg: &str) -> Round11Error {
    Round11Error::InvalidReader(msg.to_string())
}

fn err_variant(msg: &str) -> Round11Error {
    Round11Error::InvalidVariantSwitch(msg.to_string())
}

fn err_session(msg: &str) -> Round11Error {
    Round11Error::InvalidAudioSession(msg.to_string())
}

fn err_cadence(msg: &str) -> Round11Error {
    Round11Error::InvalidCadence(msg.to_string())
}

// ---------------------------------------------------------------------
// Asset reader backpressure
// ---------------------------------------------------------------------

/// One sample buffer: presentation time and a payload tag. The
/// `copied` flag records whether the reader copied the sample
/// data (alwaysCopiesSampleData) or handed over the original.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SampleBuffer11 {
    pub pts: f64,
    pub duration: f64,
    pub tag: u64,
    pub copied: bool,
}

/// Reader status, mirroring AVAssetReaderStatus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReaderStatus11 {
    Unknown,
    Reading,
    Completed,
    Failed,
    Cancelled,
}

/// One reader output: a bounded sample queue. When the queue is
/// full the producer stalls; that stall is the backpressure
/// signal the reader reports.
#[derive(Debug, Clone, PartialEq)]
pub struct ReaderOutput11 {
    pub track_id: u32,
    queue: VecDeque<SampleBuffer11>,
    pub max_depth: usize,
    pub always_copies: bool,
    pub stalls: u64,
    pub dropped_out_of_range: u64,
}

impl ReaderOutput11 {
    pub fn new11(track_id: u32, max_depth: usize, always_copies: bool) -> ReaderOutput11 {
        ReaderOutput11 {
            track_id,
            queue: VecDeque::new(),
            max_depth,
            always_copies,
            stalls: 0,
            dropped_out_of_range: 0,
        }
    }

    pub fn queued11(&self) -> usize {
        self.queue.len()
    }
}

/// An asset reader pulling samples from a fixed sample list per
/// output. `produce11` moves samples into output queues until
/// one fills (a stall) or the source ends; `copy_next11` is the
/// consumer pull. Samples outside the reader's time range are
/// dropped and counted. The reader completes when every source
/// is exhausted and every queue is drained.
#[derive(Debug, Clone, PartialEq)]
pub struct AssetReader11 {
    pub status: ReaderStatus11,
    pub time_range: (f64, f64),
    outputs: Vec<ReaderOutput11>,
    sources: Vec<VecDeque<SampleBuffer11>>,
    pub error: Option<String>,
}

impl AssetReader11 {
    pub fn new11(
        outputs: Vec<ReaderOutput11>,
        sources: Vec<Vec<SampleBuffer11>>,
        time_range: (f64, f64),
    ) -> Round11Result<AssetReader11> {
        if outputs.is_empty() {
            return Err(err_reader("reader has no outputs"));
        }
        if outputs.len() != sources.len() {
            return Err(err_reader("outputs and sources differ in count"));
        }
        if !(time_range.1 > time_range.0) {
            return Err(err_reader("time range is empty or reversed"));
        }
        for output in &outputs {
            if output.max_depth == 0 {
                return Err(err_reader("output queue depth must be at least 1"));
            }
        }
        Ok(AssetReader11 {
            status: ReaderStatus11::Unknown,
            time_range,
            outputs,
            sources: sources.into_iter().map(VecDeque::from).collect(),
            error: None,
        })
    }

    pub fn start_reading11(&mut self) -> Round11Result<()> {
        match self.status {
            ReaderStatus11::Unknown => {
                self.status = ReaderStatus11::Reading;
                Ok(())
            }
            other => Err(err_reader(&format!(
                "cannot start reading from status {other:?}"
            ))),
        }
    }

    /// Produce into every output queue until each fills or its
    /// source ends. Returns the number of samples queued. A
    /// full queue with source samples remaining counts one
    /// stall per produce call.
    pub fn produce11(&mut self) -> Round11Result<usize> {
        if self.status != ReaderStatus11::Reading {
            return Err(err_reader("reader is not reading"));
        }
        let mut queued = 0usize;
        for i in 0..self.outputs.len() {
            loop {
                let Some(sample) = self.sources[i].front().copied() else {
                    break;
                };
                if sample.pts < self.time_range.0 || sample.pts >= self.time_range.1 {
                    self.sources[i].pop_front();
                    self.outputs[i].dropped_out_of_range += 1;
                    continue;
                }
                if self.outputs[i].queue.len() >= self.outputs[i].max_depth {
                    self.outputs[i].stalls += 1;
                    break;
                }
                self.sources[i].pop_front();
                let mut sample = sample;
                sample.copied = self.outputs[i].always_copies;
                self.outputs[i].queue.push_back(sample);
                queued += 1;
            }
        }
        self.update_completion11();
        Ok(queued)
    }

    /// Consumer pull: the next sample buffer for an output, or
    /// None when the queue is empty. Pulling from a reader that
    /// has not started is an error.
    pub fn copy_next11(
        &mut self,
        output_index: usize,
    ) -> Round11Result<Option<SampleBuffer11>> {
        match self.status {
            ReaderStatus11::Unknown => {
                return Err(err_reader("reader has not started"));
            }
            ReaderStatus11::Failed => {
                return Err(err_reader("reader failed"));
            }
            ReaderStatus11::Cancelled => {
                return Err(err_reader("reader was cancelled"));
            }
            _ => {}
        }
        let output = self
            .outputs
            .get_mut(output_index)
            .ok_or_else(|| err_reader(&format!("no output {output_index}")))?;
        let sample = output.queue.pop_front();
        self.update_completion11();
        Ok(sample)
    }

    fn update_completion11(&mut self) {
        if self.status != ReaderStatus11::Reading {
            return;
        }
        let sources_done = self.sources.iter().all(|s| s.is_empty());
        let queues_done = self.outputs.iter().all(|o| o.queue.is_empty());
        if sources_done && queues_done {
            self.status = ReaderStatus11::Completed;
        }
    }

    pub fn cancel_reading11(&mut self) {
        if self.status == ReaderStatus11::Reading || self.status == ReaderStatus11::Unknown {
            self.status = ReaderStatus11::Cancelled;
            for output in &mut self.outputs {
                output.queue.clear();
            }
        }
    }

    pub fn fail11(&mut self, message: &str) {
        self.status = ReaderStatus11::Failed;
        self.error = Some(message.to_string());
    }

    pub fn output11(&self, index: usize) -> Option<&ReaderOutput11> {
        self.outputs.get(index)
    }
}

// ---------------------------------------------------------------------
// HLS variant bandwidth switching
// ---------------------------------------------------------------------

/// One variant stream in an HLS ladder.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Variant11 {
    pub bandwidth: u64,
    pub width: u32,
    pub height: u32,
}

/// An ABR switcher over a variant ladder sorted by bandwidth.
/// Throughput samples feed an EWMA estimate. Switching up
/// requires the estimate to clear the next variant's bandwidth
/// times `up_factor` for `up_samples` consecutive samples
/// (hysteresis against oscillation); switching down is
/// immediate when the estimate falls below the current
/// bandwidth times `down_factor`, dropping straight to the
/// highest variant the estimate supports. Optional caps limit
/// the ladder by peak bitrate and resolution height.
#[derive(Debug, Clone, PartialEq)]
pub struct VariantSwitcher11 {
    variants: Vec<Variant11>,
    current: usize,
    estimate: Option<f64>,
    ewma_alpha: f64,
    up_factor: f64,
    down_factor: f64,
    up_samples_needed: u32,
    up_streak: u32,
    max_bitrate: Option<u64>,
    max_height: Option<u32>,
    pub switches: u64,
}

impl VariantSwitcher11 {
    pub fn new11(mut variants: Vec<Variant11>) -> Round11Result<VariantSwitcher11> {
        if variants.is_empty() {
            return Err(err_variant("variant ladder is empty"));
        }
        for variant in &variants {
            if variant.bandwidth == 0 {
                return Err(err_variant("variant bandwidth must be nonzero"));
            }
        }
        variants.sort_by_key(|v| v.bandwidth);
        for pair in variants.windows(2) {
            if pair[0].bandwidth == pair[1].bandwidth {
                return Err(err_variant("duplicate variant bandwidth"));
            }
        }
        Ok(VariantSwitcher11 {
            variants,
            current: 0,
            estimate: None,
            ewma_alpha: 0.3,
            up_factor: 1.25,
            down_factor: 0.9,
            up_samples_needed: 2,
            up_streak: 0,
            max_bitrate: None,
            max_height: None,
            switches: 0,
        })
    }

    pub fn set_caps11(&mut self, max_bitrate: Option<u64>, max_height: Option<u32>) {
        self.max_bitrate = max_bitrate;
        self.max_height = max_height;
        // Caps apply immediately: a current variant above a cap
        // drops to the highest allowed one.
        let allowed = self.highest_allowed11();
        if self.current > allowed {
            self.current = allowed;
            self.switches += 1;
            self.up_streak = 0;
        }
    }

    fn allowed11(&self, index: usize) -> bool {
        let variant = &self.variants[index];
        if let Some(cap) = self.max_bitrate {
            if variant.bandwidth > cap {
                return false;
            }
        }
        if let Some(cap) = self.max_height {
            if variant.height > cap {
                return false;
            }
        }
        true
    }

    fn highest_allowed11(&self) -> usize {
        (0..self.variants.len())
            .rev()
            .find(|&i| self.allowed11(i))
            .unwrap_or(0)
    }

    pub fn current11(&self) -> &Variant11 {
        &self.variants[self.current]
    }

    pub fn estimate11(&self) -> Option<f64> {
        self.estimate
    }

    /// Feed one throughput sample (bits per second). Returns
    /// the variant index after any switch this sample caused.
    pub fn sample11(&mut self, throughput_bps: f64) -> Round11Result<usize> {
        if !(throughput_bps > 0.0) || !throughput_bps.is_finite() {
            return Err(err_variant("throughput sample must be positive"));
        }
        let estimate = match self.estimate {
            None => throughput_bps,
            Some(prev) => self.ewma_alpha * throughput_bps + (1.0 - self.ewma_alpha) * prev,
        };
        self.estimate = Some(estimate);
        let current_bw = self.variants[self.current].bandwidth as f64;
        if estimate < current_bw * self.down_factor && self.current > 0 {
            // Drop to the highest variant the estimate supports
            // outright, respecting caps.
            let mut target = 0usize;
            for i in 0..self.variants.len() {
                if self.allowed11(i) && (self.variants[i].bandwidth as f64) <= estimate {
                    target = i;
                }
            }
            if target != self.current {
                self.current = target;
                self.switches += 1;
            }
            self.up_streak = 0;
            return Ok(self.current);
        }
        // Up-switch path: the next allowed variant above current.
        let next = (self.current + 1..self.variants.len()).find(|&i| self.allowed11(i));
        if let Some(next) = next {
            let needed = self.variants[next].bandwidth as f64 * self.up_factor;
            if estimate >= needed {
                self.up_streak += 1;
                if self.up_streak >= self.up_samples_needed {
                    self.current = next;
                    self.switches += 1;
                    self.up_streak = 0;
                }
            } else {
                self.up_streak = 0;
            }
        }
        Ok(self.current)
    }
}

// ---------------------------------------------------------------------
// Audio session interruption handling
// ---------------------------------------------------------------------

/// Session category, reduced to the behaviors interruption
/// handling distinguishes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionCategory11 {
    Playback,
    Record,
    PlayAndRecord,
    Ambient,
}

/// Events the session delivers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionEvent11 {
    InterruptionBegan,
    InterruptionEnded { should_resume: bool },
    RouteOldDeviceUnavailable,
    RouteNewDeviceAvailable,
    SecondaryAudioHintBegin,
    SecondaryAudioHintEnd,
}

/// Actions the app takes in response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionAction11 {
    Pause,
    Resume,
    Duck,
    Unduck,
    None,
}

/// Audio session state: whether the app is playing, whether an
/// interruption is in progress, and whether secondary audio is
/// ducking this app's output.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AudioSession11 {
    pub category: SessionCategory11,
    pub playing: bool,
    pub interrupted: bool,
    pub ducked: bool,
    pub mix_with_others: bool,
    pub duck_others: bool,
}

impl AudioSession11 {
    pub fn new11(category: SessionCategory11) -> AudioSession11 {
        AudioSession11 {
            category,
            playing: false,
            interrupted: false,
            ducked: false,
            mix_with_others: false,
            duck_others: false,
        }
    }

    pub fn set_playing11(&mut self, playing: bool) -> Round11Result<()> {
        if playing && self.interrupted {
            return Err(err_session("cannot start playback during an interruption"));
        }
        self.playing = playing;
        Ok(())
    }

    /// Handle one session event and return the action the app
    /// should take. Rules: an interruption pauses playback; the
    /// end resumes only when the system says it should and the
    /// app was playing; losing the old output device pauses;
    /// a new device never auto-resumes; secondary-audio hints
    /// duck only when the session mixes with others.
    pub fn handle11(&mut self, event: SessionEvent11) -> SessionAction11 {
        match event {
            SessionEvent11::InterruptionBegan => {
                if self.interrupted {
                    return SessionAction11::None;
                }
                self.interrupted = true;
                if self.playing {
                    self.playing = false;
                    SessionAction11::Pause
                } else {
                    SessionAction11::None
                }
            }
            SessionEvent11::InterruptionEnded { should_resume } => {
                if !self.interrupted {
                    return SessionAction11::None;
                }
                self.interrupted = false;
                if should_resume && self.category != SessionCategory11::Ambient {
                    self.playing = true;
                    SessionAction11::Resume
                } else {
                    SessionAction11::None
                }
            }
            SessionEvent11::RouteOldDeviceUnavailable => {
                if self.playing {
                    self.playing = false;
                    SessionAction11::Pause
                } else {
                    SessionAction11::None
                }
            }
            SessionEvent11::RouteNewDeviceAvailable => SessionAction11::None,
            SessionEvent11::SecondaryAudioHintBegin => {
                if self.mix_with_others && self.playing && !self.ducked {
                    self.ducked = true;
                    SessionAction11::Duck
                } else {
                    SessionAction11::None
                }
            }
            SessionEvent11::SecondaryAudioHintEnd => {
                if self.ducked {
                    self.ducked = false;
                    SessionAction11::Unduck
                } else {
                    SessionAction11::None
                }
            }
        }
    }
}

// ---------------------------------------------------------------------
// Frame rate conversion cadence
// ---------------------------------------------------------------------

/// The result of a frame rate conversion over a window: the
/// source frame index shown at each output tick, plus duplicate
/// and drop counts.
#[derive(Debug, Clone, PartialEq)]
pub struct Cadence11 {
    pub frames: Vec<u32>,
    pub duplicates: u32,
    pub drops: u32,
}

/// Convert `source_frames` frames at `source_fps` to
/// `output_fps` by nearest-frame sampling: output tick k at
/// time k/output_fps shows the source frame nearest that time.
/// Duplicates count output ticks repeating the previous source
/// frame; drops count source frames never shown.
pub fn convert_cadence11(
    source_fps: f64,
    output_fps: f64,
    source_frames: u32,
) -> Round11Result<Cadence11> {
    if !(source_fps > 0.0) || !source_fps.is_finite() {
        return Err(err_cadence("source fps must be positive"));
    }
    if !(output_fps > 0.0) || !output_fps.is_finite() {
        return Err(err_cadence("output fps must be positive"));
    }
    if source_frames == 0 {
        return Err(err_cadence("source frame count must be nonzero"));
    }
    let duration = source_frames as f64 / source_fps;
    let output_count = (duration * output_fps).round() as u32;
    if output_count == 0 {
        return Err(err_cadence("window holds no output frames"));
    }
    let mut frames: Vec<u32> = Vec::new();
    let mut duplicates = 0u32;
    let mut shown = vec![false; source_frames as usize];
    for k in 0..output_count {
        let t = k as f64 / output_fps;
        let nearest = (t * source_fps).round() as u32;
        let index = nearest.min(source_frames - 1);
        if let Some(&prev) = frames.last() {
            if prev == index {
                duplicates += 1;
            }
        }
        shown[index as usize] = true;
        frames.push(index);
    }
    let drops = shown.iter().filter(|&&s| !s).count() as u32;
    Ok(Cadence11 {
        frames,
        duplicates,
        drops,
    })
}

/// The repeating cadence pattern length for a rational rate
/// pair: the smallest output tick count after which the
/// source-frame offsets repeat, for rates given as exact
/// fractions (numerator/denominator). Returns
/// (output_ticks, source_frames) per period.
pub fn cadence_period11(
    source_num: u32,
    source_den: u32,
    output_num: u32,
    output_den: u32,
) -> Round11Result<(u32, u32)> {
    if source_num == 0 || source_den == 0 || output_num == 0 || output_den == 0 {
        return Err(err_cadence("rate parts must be nonzero"));
    }
    // S source frames and O output ticks span the same time
    // when S*source_den/source_num == O*output_den/output_num,
    // so S/O = (source_num*output_den)/(source_den*output_num)
    // reduced by the gcd.
    let num = source_num as u64 * output_den as u64;
    let den = source_den as u64 * output_num as u64;
    let g = gcd11(num, den);
    let source_frames = (num / g) as u32;
    let output_ticks = (den / g) as u32;
    Ok((output_ticks, source_frames))
}

fn gcd11(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        let r = a % b;
        a = b;
        b = r;
    }
    a
}

#[cfg(test)]
mod tests {
    use super::*;

    fn samples11(count: u32) -> Vec<SampleBuffer11> {
        (0..count)
            .map(|i| SampleBuffer11 {
                pts: i as f64,
                duration: 1.0,
                tag: i as u64,
                copied: false,
            })
            .collect()
    }

    #[test]
    fn reader_backpressure_stalls_and_completes() {
        let outputs = vec![ReaderOutput11::new11(1, 2, true)];
        let mut reader =
            AssetReader11::new11(outputs, vec![samples11(5)], (0.0, 10.0)).unwrap();
        assert!(reader.copy_next11(0).is_err());
        reader.start_reading11().unwrap();
        assert_eq!(reader.produce11().unwrap(), 2);
        assert_eq!(reader.output11(0).unwrap().stalls, 1);
        let first = reader.copy_next11(0).unwrap().unwrap();
        assert_eq!(first.tag, 0);
        assert!(first.copied);
        assert_eq!(reader.produce11().unwrap(), 1);
        let mut tags = vec![0u64];
        while reader.status == ReaderStatus11::Reading {
            reader.produce11().unwrap();
            while let Some(sample) = reader.copy_next11(0).unwrap() {
                tags.push(sample.tag);
            }
        }
        assert_eq!(reader.status, ReaderStatus11::Completed);
        assert_eq!(tags, vec![0, 1, 2, 3, 4]);
    }

    #[test]
    fn reader_drops_out_of_range_and_cancels() {
        let outputs = vec![ReaderOutput11::new11(1, 10, false)];
        let mut reader =
            AssetReader11::new11(outputs, vec![samples11(6)], (2.0, 5.0)).unwrap();
        reader.start_reading11().unwrap();
        reader.produce11().unwrap();
        assert_eq!(reader.output11(0).unwrap().dropped_out_of_range, 3);
        let sample = reader.copy_next11(0).unwrap().unwrap();
        assert_eq!(sample.tag, 2);
        assert!(!sample.copied);
        reader.cancel_reading11();
        assert_eq!(reader.status, ReaderStatus11::Cancelled);
        assert!(reader.copy_next11(0).is_err());
        assert!(AssetReader11::new11(vec![], vec![], (0.0, 1.0)).is_err());
    }

    fn ladder11() -> Vec<Variant11> {
        vec![
            Variant11 { bandwidth: 400_000, width: 640, height: 360 },
            Variant11 { bandwidth: 800_000, width: 854, height: 480 },
            Variant11 { bandwidth: 1_600_000, width: 1280, height: 720 },
            Variant11 { bandwidth: 3_200_000, width: 1920, height: 1080 },
        ]
    }

    #[test]
    fn variant_switches_up_with_hysteresis() {
        let mut switcher = VariantSwitcher11::new11(ladder11()).unwrap();
        // One strong sample sets the estimate but needs a second
        // consecutive sample above the threshold to switch.
        assert_eq!(switcher.sample11(2_000_000.0).unwrap(), 0);
        assert_eq!(switcher.sample11(2_000_000.0).unwrap(), 1);
        assert_eq!(switcher.switches, 1);
        // Estimate stays 2.0M: next needs 1.6M * 1.25 = 2.0M,
        // met exactly, so two more samples switch again.
        switcher.sample11(2_000_000.0).unwrap();
        assert_eq!(switcher.sample11(2_000_000.0).unwrap(), 2);
        assert_eq!(switcher.current11().height, 720);
    }

    #[test]
    fn variant_switches_down_immediately_and_caps() {
        let mut switcher = VariantSwitcher11::new11(ladder11()).unwrap();
        for _ in 0..6 {
            switcher.sample11(5_000_000.0).unwrap();
        }
        assert_eq!(switcher.current11().bandwidth, 3_200_000);
        // A collapse: EWMA drops below 3.2M*0.9 after enough
        // weak samples, then falls straight to a supported rung.
        for _ in 0..10 {
            switcher.sample11(500_000.0).unwrap();
        }
        assert_eq!(switcher.current11().bandwidth, 400_000);
        // Caps: height cap 480 forbids the top two rungs.
        let mut capped = VariantSwitcher11::new11(ladder11()).unwrap();
        capped.set_caps11(None, Some(480));
        for _ in 0..8 {
            capped.sample11(5_000_000.0).unwrap();
        }
        assert_eq!(capped.current11().height, 480);
        assert!(switcher.sample11(0.0).is_err());
    }

    #[test]
    fn session_interruption_pause_resume() {
        let mut session = AudioSession11::new11(SessionCategory11::Playback);
        session.set_playing11(true).unwrap();
        assert_eq!(
            session.handle11(SessionEvent11::InterruptionBegan),
            SessionAction11::Pause
        );
        assert!(!session.playing);
        assert!(session.set_playing11(true).is_err());
        assert_eq!(
            session.handle11(SessionEvent11::InterruptionEnded { should_resume: true }),
            SessionAction11::Resume
        );
        assert!(session.playing);
        // Route loss pauses; a new device does not resume.
        assert_eq!(
            session.handle11(SessionEvent11::RouteOldDeviceUnavailable),
            SessionAction11::Pause
        );
        assert_eq!(
            session.handle11(SessionEvent11::RouteNewDeviceAvailable),
            SessionAction11::None
        );
        assert!(!session.playing);
    }

    #[test]
    fn session_ducking_needs_mix_with_others() {
        let mut session = AudioSession11::new11(SessionCategory11::Playback);
        session.set_playing11(true).unwrap();
        assert_eq!(
            session.handle11(SessionEvent11::SecondaryAudioHintBegin),
            SessionAction11::None
        );
        session.mix_with_others = true;
        assert_eq!(
            session.handle11(SessionEvent11::SecondaryAudioHintBegin),
            SessionAction11::Duck
        );
        assert_eq!(
            session.handle11(SessionEvent11::SecondaryAudioHintEnd),
            SessionAction11::Unduck
        );
        // Ambient sessions never resume after an interruption.
        let mut ambient = AudioSession11::new11(SessionCategory11::Ambient);
        ambient.set_playing11(true).unwrap();
        ambient.handle11(SessionEvent11::InterruptionBegan);
        assert_eq!(
            ambient.handle11(SessionEvent11::InterruptionEnded { should_resume: true }),
            SessionAction11::None
        );
    }

    #[test]
    fn cadence_24_to_30_pulldown() {
        let cadence = convert_cadence11(24.0, 30.0, 24).unwrap();
        assert_eq!(cadence.frames.len(), 30);
        assert_eq!(cadence.drops, 0);
        assert_eq!(cadence.duplicates, 6);
        // Nearest-frame pulldown: tick 2 (t=2/30) is nearest
        // source frame 2, so frame 2 repeats at tick 3.
        assert_eq!(&cadence.frames[0..5], &[0, 1, 2, 2, 3]);
        let down = convert_cadence11(30.0, 24.0, 30).unwrap();
        assert_eq!(down.frames.len(), 24);
        assert_eq!(down.duplicates, 0);
        assert_eq!(down.drops, 6);
        assert!(convert_cadence11(0.0, 30.0, 24).is_err());
    }

    #[test]
    fn cadence_period_rational() {
        // 24000/1001 -> 30000/1001: period 5 output ticks over
        // 4 source frames (the 3:2 cycle).
        assert_eq!(cadence_period11(24000, 1001, 30000, 1001).unwrap(), (5, 4));
        // 24 -> 30 integer rates: same 5 over 4.
        assert_eq!(cadence_period11(24, 1, 30, 1).unwrap(), (5, 4));
        // Equal rates: 1 over 1.
        assert_eq!(cadence_period11(30, 1, 30, 1).unwrap(), (1, 1));
        assert!(cadence_period11(0, 1, 30, 1).is_err());
    }
}
