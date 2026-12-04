//! Round 12: AVPlayerLooper queue cycling, metadata item
//! extraction by key space, capture session preset
//! negotiation, and timecode track interpretation.

use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum Round12Error {
    InvalidLooper(String),
    InvalidMetadata(String),
    InvalidCapture(String),
    InvalidTimecode(String),
}

impl fmt::Display for Round12Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Round12Error::InvalidLooper(m) => write!(f, "invalid looper: {m}"),
            Round12Error::InvalidMetadata(m) => {
                write!(f, "invalid metadata: {m}")
            }
            Round12Error::InvalidCapture(m) => {
                write!(f, "invalid capture session: {m}")
            }
            Round12Error::InvalidTimecode(m) => {
                write!(f, "invalid timecode: {m}")
            }
        }
    }
}

impl std::error::Error for Round12Error {}

pub type Round12Result<T> = Result<T, Round12Error>;

fn err_loop(msg: &str) -> Round12Error {
    Round12Error::InvalidLooper(msg.to_string())
}

fn err_meta(msg: &str) -> Round12Error {
    Round12Error::InvalidMetadata(msg.to_string())
}

fn err_cap(msg: &str) -> Round12Error {
    Round12Error::InvalidCapture(msg.to_string())
}

fn err_tc(msg: &str) -> Round12Error {
    Round12Error::InvalidTimecode(msg.to_string())
}

// ---------------------------------------------------------------------
// AVPlayerLooper queue cycling
// ---------------------------------------------------------------------

/// Loops one template item: playback advances through the
/// item, and at its end the loop count increments and playback
/// restarts gaplessly (overshoot carries into the next loop).
/// A finite loop count finishes after that many complete
/// plays; the count is the number of loops requested beyond
/// the first play, matching AVPlayerLooper's loopCount
/// semantics where -1 means loop forever.
#[derive(Debug, Clone, PartialEq)]
pub struct PlayerLooper12 {
    pub item_duration: f64,
    /// -1 loops forever; otherwise the total number of plays
    /// is loop_count + 1.
    pub loop_count: i64,
    pub position: f64,
    pub loops_completed: u64,
    pub playing: bool,
    pub finished: bool,
}

impl PlayerLooper12 {
    pub fn new12(item_duration: f64, loop_count: i64) -> Round12Result<Self> {
        if !item_duration.is_finite() || item_duration <= 0.0 {
            return Err(err_loop("item duration must be positive"));
        }
        if loop_count < -1 {
            return Err(err_loop("loop count must be -1 or greater"));
        }
        Ok(PlayerLooper12 {
            item_duration,
            loop_count,
            position: 0.0,
            loops_completed: 0,
            playing: false,
            finished: false,
        })
    }

    pub fn play12(&mut self) {
        if !self.finished {
            self.playing = true;
        }
    }

    pub fn pause12(&mut self) {
        self.playing = false;
    }

    fn total_plays12(&self) -> Option<u64> {
        if self.loop_count < 0 {
            None
        } else {
            Some(self.loop_count as u64 + 1)
        }
    }

    /// Advances playback by `dt` wall seconds. Returns the
    /// number of loop boundaries crossed. When a finite loop
    /// count completes, playback finishes at the item end and
    /// further advancement does nothing.
    pub fn advance12(&mut self, dt: f64) -> Round12Result<u64> {
        if !dt.is_finite() || dt < 0.0 {
            return Err(err_loop("advance must be finite and non-negative"));
        }
        if !self.playing || self.finished || dt == 0.0 {
            return Ok(0);
        }
        let mut remaining = dt;
        let mut crossed = 0u64;
        loop {
            let to_end = self.item_duration - self.position;
            if remaining < to_end {
                self.position += remaining;
                return Ok(crossed);
            }
            remaining -= to_end;
            crossed += 1;
            self.loops_completed += 1;
            if let Some(total) = self.total_plays12() {
                if self.loops_completed >= total {
                    self.position = self.item_duration;
                    self.finished = true;
                    self.playing = false;
                    return Ok(crossed);
                }
            }
            self.position = 0.0;
            if remaining == 0.0 {
                return Ok(crossed);
            }
        }
    }

    /// Seeks within the current loop. Seeking does not change
    /// the completed-loop count; seeking a finished looper to
    /// before the end revives it (paused).
    pub fn seek12(&mut self, time: f64) -> Round12Result<()> {
        if !time.is_finite() || time < 0.0 || time > self.item_duration {
            return Err(err_loop("seek target outside the item"));
        }
        self.position = time;
        if self.finished && time < self.item_duration {
            self.finished = false;
            self.loops_completed = self.loops_completed.saturating_sub(1);
        }
        Ok(())
    }

    /// Changes the loop count mid-playback. Lowering it below
    /// the plays already completed finishes playback at the
    /// next boundary; the current play is never cut short.
    pub fn set_loop_count12(&mut self, loop_count: i64) -> Round12Result<()> {
        if loop_count < -1 {
            return Err(err_loop("loop count must be -1 or greater"));
        }
        self.loop_count = loop_count;
        Ok(())
    }

    /// Plays remaining including the current one, or None when
    /// looping forever.
    pub fn plays_remaining12(&self) -> Option<u64> {
        self.total_plays12()
            .map(|total| total.saturating_sub(self.loops_completed))
    }
}

// ---------------------------------------------------------------------
// Metadata extraction by key space
// ---------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeySpace12 {
    Common,
    ITunes,
    QuickTime,
    Id3,
}

#[derive(Debug, Clone, PartialEq)]
pub enum MetaValue12 {
    Text(String),
    Number(f64),
    /// (number, total) pair, e.g. track 3 of 12.
    Pair(u32, u32),
    Date(String),
    Data(Vec<u8>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct MetadataItem12 {
    pub key_space: KeySpace12,
    pub key: String,
    pub value: MetaValue12,
    /// BCP 47 language tag; None means untagged.
    pub language: Option<String>,
}

impl MetadataItem12 {
    pub fn text12(space: KeySpace12, key: &str, value: &str) -> Self {
        MetadataItem12 {
            key_space: space,
            key: key.to_string(),
            value: MetaValue12::Text(value.to_string()),
            language: None,
        }
    }
}

/// All items in one key space with one key.
pub fn extract_metadata12<'a>(
    items: &'a [MetadataItem12],
    space: KeySpace12,
    key: &str,
) -> Vec<&'a MetadataItem12> {
    items
        .iter()
        .filter(|i| i.key_space == space && i.key == key)
        .collect()
}

/// Maps an iTunes metadata key to its common key, when one
/// exists.
pub fn itunes_to_common12(key: &str) -> Option<&'static str> {
    match key {
        "©nam" => Some("title"),
        "©ART" | "aART" => Some("artist"),
        "©alb" => Some("albumName"),
        "©day" => Some("creationDate"),
        "©gen" | "gnre" => Some("genre"),
        "©wrt" => Some("composer"),
        "©cmt" => Some("description"),
        "©too" => Some("encoder"),
        "trkn" => Some("trackNumber"),
        "disk" => Some("discNumber"),
        "©cpy" => Some("copyright"),
        "desc" => Some("subtitle"),
        "ldes" => Some("description"),
        "tvsh" => Some("show"),
        _ => None,
    }
}

/// The common-metadata view of an item list: common-space
/// items pass through, iTunes items with a common mapping are
/// re-keyed, everything else is dropped. When both a common
/// item and a mapped iTunes item carry the same key, the
/// common one wins.
pub fn common_metadata12(items: &[MetadataItem12]) -> Vec<MetadataItem12> {
    let mut out: Vec<MetadataItem12> = Vec::new();
    // Common items first so they win over mapped duplicates
    // regardless of list order.
    for item in items {
        if item.key_space == KeySpace12::Common {
            out.push(item.clone());
        }
    }
    for item in items {
        if item.key_space == KeySpace12::ITunes {
            if let Some(common_key) = itunes_to_common12(&item.key) {
                if !out.iter().any(|o: &MetadataItem12| o.key == common_key) {
                    out.push(MetadataItem12 {
                        key_space: KeySpace12::Common,
                        key: common_key.to_string(),
                        value: item.value.clone(),
                        language: item.language.clone(),
                    });
                }
            }
        }
    }
    out
}

/// Picks the best item for a language: exact tag match first,
/// then a primary-subtag match (en-US for en), then an
/// untagged item.
pub fn metadata_for_language12<'a>(
    items: &[&'a MetadataItem12],
    language: &str,
) -> Option<&'a MetadataItem12> {
    if let Some(item) = items
        .iter()
        .find(|i| i.language.as_deref() == Some(language))
    {
        return Some(item);
    }
    let primary = language.split('-').next().unwrap_or(language);
    if let Some(item) = items.iter().find(|i| {
        i.language
            .as_deref()
            .map(|l| l.split('-').next() == Some(primary))
            .unwrap_or(false)
    }) {
        return Some(item);
    }
    items.iter().find(|i| i.language.is_none()).copied()
}

/// Parses an iTunes trkn/disk data value: two reserved bytes,
/// a big-endian u16 number, a big-endian u16 total.
pub fn parse_pair_data12(data: &[u8]) -> Round12Result<(u32, u32)> {
    if data.len() < 6 {
        return Err(err_meta("pair data needs at least 6 bytes"));
    }
    let number = u16::from_be_bytes([data[2], data[3]]) as u32;
    let total = u16::from_be_bytes([data[4], data[5]]) as u32;
    Ok((number, total))
}

/// The text value of an item, when it has one.
pub fn meta_text12(item: &MetadataItem12) -> Option<&str> {
    match &item.value {
        MetaValue12::Text(s) => Some(s),
        _ => None,
    }
}

// ---------------------------------------------------------------------
// Capture session preset negotiation
// ---------------------------------------------------------------------

/// AVCaptureSession presets with their minimum format
/// requirements (width, height, min fps).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapturePreset12 {
    Low,
    Medium,
    High,
    Photo,
    Cif352x288,
    Vga640x480,
    Hd720p,
    Hd1080p,
    Hd4k,
}

impl CapturePreset12 {
    pub fn minimum12(&self) -> (u32, u32, f64) {
        match self {
            CapturePreset12::Low => (192, 144, 15.0),
            CapturePreset12::Medium => (480, 360, 30.0),
            CapturePreset12::High => (1280, 720, 30.0),
            CapturePreset12::Photo => (1280, 960, 1.0),
            CapturePreset12::Cif352x288 => (352, 288, 15.0),
            CapturePreset12::Vga640x480 => (640, 480, 30.0),
            CapturePreset12::Hd720p => (1280, 720, 30.0),
            CapturePreset12::Hd1080p => (1920, 1080, 30.0),
            CapturePreset12::Hd4k => (3840, 2160, 30.0),
        }
    }

    /// Presets from most to least demanding, for fallback.
    pub fn ladder12() -> [CapturePreset12; 9] {
        [
            CapturePreset12::Hd4k,
            CapturePreset12::Hd1080p,
            CapturePreset12::Photo,
            CapturePreset12::Hd720p,
            CapturePreset12::High,
            CapturePreset12::Vga640x480,
            CapturePreset12::Medium,
            CapturePreset12::Cif352x288,
            CapturePreset12::Low,
        ]
    }
}

/// One device format: dimensions and a frame-rate range.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DeviceFormat12 {
    pub width: u32,
    pub height: u32,
    pub min_fps: f64,
    pub max_fps: f64,
}

impl DeviceFormat12 {
    pub fn pixels12(&self) -> u64 {
        self.width as u64 * self.height as u64
    }

    pub fn supports12(&self, preset: CapturePreset12) -> bool {
        let (w, h, fps) = preset.minimum12();
        self.width >= w && self.height >= h && self.max_fps >= fps
    }
}

/// Picks the format satisfying a preset with the least excess
/// pixels (ties broken by higher max fps).
pub fn negotiate_format12(
    preset: CapturePreset12,
    formats: &[DeviceFormat12],
) -> Option<DeviceFormat12> {
    formats
        .iter()
        .filter(|f| f.supports12(preset))
        .min_by(|a, b| {
            a.pixels12()
                .cmp(&b.pixels12())
                .then(b.max_fps.partial_cmp(&a.max_fps).unwrap_or(std::cmp::Ordering::Equal))
        })
        .copied()
}

/// Whether every input device can satisfy the preset.
pub fn preset_supported12(preset: CapturePreset12, devices: &[Vec<DeviceFormat12>]) -> bool {
    !devices.is_empty()
        && devices
            .iter()
            .all(|formats| negotiate_format12(preset, formats).is_some())
}

/// The best supported preset at or below the requested one in
/// the fallback ladder, with the chosen format per device.
pub fn negotiate_preset12(
    requested: CapturePreset12,
    devices: &[Vec<DeviceFormat12>],
) -> Option<(CapturePreset12, Vec<DeviceFormat12>)> {
    let ladder = CapturePreset12::ladder12();
    let start = ladder.iter().position(|&p| p == requested)?;
    for &preset in &ladder[start..] {
        if preset_supported12(preset, devices) {
            let formats = devices
                .iter()
                .map(|d| negotiate_format12(preset, d).unwrap())
                .collect();
            return Some((preset, formats));
        }
    }
    None
}

/// A capture session with begin/commit configuration batching:
/// staged changes apply atomically on commit; a commit whose
/// staged preset is unsupported refuses and leaves the running
/// configuration untouched.
#[derive(Debug, Clone, PartialEq)]
pub struct CaptureSession12 {
    pub preset: CapturePreset12,
    pub formats: Vec<DeviceFormat12>,
    devices: Vec<Vec<DeviceFormat12>>,
    staged: Option<CapturePreset12>,
    pub running: bool,
}

impl CaptureSession12 {
    pub fn new12(devices: Vec<Vec<DeviceFormat12>>) -> Round12Result<Self> {
        if devices.is_empty() || devices.iter().any(|d| d.is_empty()) {
            return Err(err_cap("session needs devices with formats"));
        }
        let (preset, formats) = negotiate_preset12(CapturePreset12::High, &devices)
            .ok_or_else(|| err_cap("no preset is supported by every device"))?;
        Ok(CaptureSession12 {
            preset,
            formats,
            devices,
            staged: None,
            running: false,
        })
    }

    pub fn begin_configuration12(&mut self) {
        self.staged = Some(self.preset);
    }

    pub fn set_preset12(&mut self, preset: CapturePreset12) -> Round12Result<()> {
        match &mut self.staged {
            Some(staged) => {
                *staged = preset;
                Ok(())
            }
            None => {
                // Outside a configuration block the change
                // applies at once, with fallback.
                let (chosen, formats) = negotiate_preset12(preset, &self.devices)
                    .ok_or_else(|| err_cap("preset unsupported by a device"))?;
                self.preset = chosen;
                self.formats = formats;
                Ok(())
            }
        }
    }

    /// Applies the staged configuration. An unsupported staged
    /// preset refuses the whole commit.
    pub fn commit_configuration12(&mut self) -> Round12Result<()> {
        let staged = self
            .staged
            .take()
            .ok_or_else(|| err_cap("commit without begin"))?;
        if !preset_supported12(staged, &self.devices) {
            return Err(err_cap("staged preset unsupported; configuration kept"));
        }
        self.preset = staged;
        self.formats = self
            .devices
            .iter()
            .map(|d| negotiate_format12(staged, d).unwrap())
            .collect();
        Ok(())
    }

    pub fn start_running12(&mut self) {
        self.running = true;
    }

    pub fn stop_running12(&mut self) {
        self.running = false;
    }
}

// ---------------------------------------------------------------------
// Timecode track interpretation
// ---------------------------------------------------------------------

/// A timecode value. `fps` is the nominal frame rate (30 for
/// 29.97 drop-frame); `drop_frame` selects drop-frame
/// numbering, valid only at nominal 30 and 60.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timecode12 {
    pub hours: u32,
    pub minutes: u32,
    pub seconds: u32,
    pub frames: u32,
    pub fps: u32,
    pub drop_frame: bool,
}

impl Timecode12 {
    pub fn new12(
        hours: u32,
        minutes: u32,
        seconds: u32,
        frames: u32,
        fps: u32,
        drop_frame: bool,
    ) -> Round12Result<Self> {
        let tc = Timecode12 {
            hours,
            minutes,
            seconds,
            frames,
            fps,
            drop_frame,
        };
        tc.validate12()?;
        Ok(tc)
    }

    pub fn validate12(&self) -> Round12Result<()> {
        if self.fps == 0 || self.fps > 120 {
            return Err(err_tc("fps out of range"));
        }
        if self.hours > 23 || self.minutes > 59 || self.seconds > 59 {
            return Err(err_tc("timecode field out of range"));
        }
        if self.frames >= self.fps {
            return Err(err_tc("frame number at or past fps"));
        }
        if self.drop_frame {
            if self.fps != 30 && self.fps != 60 {
                return Err(err_tc("drop-frame needs nominal 30 or 60 fps"));
            }
            // Dropped numbers: the first `drop` frame numbers
            // of each minute except every tenth minute.
            let drop = self.fps / 15; // 2 at 30, 4 at 60
            if self.seconds == 0
                && self.frames < drop
                && self.minutes % 10 != 0
            {
                return Err(err_tc("frame number is dropped in drop-frame numbering"));
            }
        }
        Ok(())
    }

    /// Parses a 32-bit timecode sample as stored in a
    /// timecode track: HH MM SS FF in big-endian bytes, with
    /// the drop-frame flag in the top bit of the frames byte's
    /// high nibble position used by tmcd samples (bit 7 of the
    /// first byte). Here: byte0 = hours | (drop ? 0x80 : 0).
    pub fn parse_sample12(bytes: [u8; 4], fps: u32) -> Round12Result<Self> {
        let drop = bytes[0] & 0x80 != 0;
        Timecode12::new12(
            (bytes[0] & 0x7F) as u32,
            bytes[1] as u32,
            bytes[2] as u32,
            bytes[3] as u32,
            fps,
            drop,
        )
    }

    pub fn to_sample12(&self) -> [u8; 4] {
        [
            self.hours as u8 | if self.drop_frame { 0x80 } else { 0 },
            self.minutes as u8,
            self.seconds as u8,
            self.frames as u8,
        ]
    }

    /// The frame number this timecode labels, counting from
    /// 00:00:00:00. Drop-frame numbering skips frame numbers,
    /// not frames, so the count subtracts the dropped labels.
    pub fn frame_number12(&self) -> u64 {
        let fps = self.fps as u64;
        let nominal = ((self.hours as u64 * 60 + self.minutes as u64) * 60
            + self.seconds as u64)
            * fps
            + self.frames as u64;
        if !self.drop_frame {
            return nominal;
        }
        let drop = (self.fps / 15) as u64;
        let total_minutes = self.hours as u64 * 60 + self.minutes as u64;
        nominal - drop * (total_minutes - total_minutes / 10)
    }

    /// The inverse of `frame_number12`.
    pub fn from_frame_number12(
        frame: u64,
        fps: u32,
        drop_frame: bool,
    ) -> Round12Result<Self> {
        if fps == 0 || fps > 120 {
            return Err(err_tc("fps out of range"));
        }
        if drop_frame && fps != 30 && fps != 60 {
            return Err(err_tc("drop-frame needs nominal 30 or 60 fps"));
        }
        let fps64 = fps as u64;
        let nominal = if drop_frame {
            let drop = (fps / 15) as u64;
            let frames_per_10min = fps64 * 600 - drop * 9;
            let frames_per_min = fps64 * 60 - drop;
            let tens = frame / frames_per_10min;
            let rem = frame % frames_per_10min;
            let mins = if rem < fps64 * 60 {
                0
            } else {
                1 + (rem - fps64 * 60) / frames_per_min
            };
            frame + drop * (tens * 9 + mins)
        } else {
            frame
        };
        let frames = (nominal % fps64) as u32;
        let total_seconds = nominal / fps64;
        let seconds = (total_seconds % 60) as u32;
        let total_minutes = total_seconds / 60;
        let minutes = (total_minutes % 60) as u32;
        let hours = (total_minutes / 60) as u32;
        if hours > 23 {
            return Err(err_tc("frame number past 24 hours"));
        }
        Timecode12::new12(hours, minutes, seconds, frames, fps, drop_frame)
    }

    /// Advances by `n` frames (may be negative), wrapping at
    /// 24 hours the way timecode tracks do.
    pub fn add_frames12(&self, n: i64) -> Round12Result<Self> {
        let day_frames = if self.drop_frame {
            // Frames in 24h of drop-frame numbering.
            let drop = (self.fps / 15) as u64;
            self.fps as u64 * 86400 - drop * (1440 - 144)
        } else {
            self.fps as u64 * 86400
        };
        let cur = self.frame_number12() as i64;
        let wrapped = (cur + n).rem_euclid(day_frames as i64) as u64;
        Timecode12::from_frame_number12(wrapped, self.fps, self.drop_frame)
    }

    pub fn format12(&self) -> String {
        let sep = if self.drop_frame { ';' } else { ':' };
        format!(
            "{:02}:{:02}:{:02}{}{:02}",
            self.hours, self.minutes, self.seconds, sep, self.frames
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn looper_cycles_gaplessly() {
        let mut l = PlayerLooper12::new12(2.0, -1).unwrap();
        assert_eq!(l.advance12(5.0).unwrap(), 0); // paused
        l.play12();
        assert_eq!(l.advance12(5.0).unwrap(), 2);
        assert_eq!(l.position, 1.0);
        assert_eq!(l.loops_completed, 2);
        assert_eq!(l.plays_remaining12(), None);
        l.pause12();
        assert_eq!(l.advance12(10.0).unwrap(), 0);
        assert_eq!(l.position, 1.0);
    }

    #[test]
    fn looper_finite_count_finishes_and_revives() {
        let mut l = PlayerLooper12::new12(2.0, 2).unwrap(); // 3 plays
        l.play12();
        assert_eq!(l.advance12(7.0).unwrap(), 3);
        assert!(l.finished);
        assert_eq!(l.position, 2.0);
        assert_eq!(l.plays_remaining12(), Some(0));
        assert_eq!(l.advance12(1.0).unwrap(), 0);
        // Seek back revives with one play left.
        l.seek12(0.5).unwrap();
        assert!(!l.finished);
        assert_eq!(l.plays_remaining12(), Some(1));
        l.play12();
        assert_eq!(l.advance12(2.0).unwrap(), 1);
        assert!(l.finished);
    }

    #[test]
    fn looper_count_change_and_refusals() {
        let mut l = PlayerLooper12::new12(1.0, -1).unwrap();
        l.play12();
        l.advance12(5.5).unwrap();
        assert_eq!(l.loops_completed, 5);
        l.set_loop_count12(5).unwrap(); // 6 plays total
        assert_eq!(l.plays_remaining12(), Some(1));
        assert_eq!(l.advance12(1.0).unwrap(), 1);
        assert!(l.finished);

        assert!(PlayerLooper12::new12(0.0, -1).is_err());
        assert!(PlayerLooper12::new12(1.0, -2).is_err());
        assert!(l.seek12(2.0).is_err());
        assert!(l.advance12(-1.0).is_err());
        assert!(l.set_loop_count12(-5).is_err());
    }

    #[test]
    fn metadata_extraction_and_common_mapping() {
        let items = vec![
            MetadataItem12::text12(KeySpace12::ITunes, "©nam", "iTunes Song"),
            MetadataItem12::text12(KeySpace12::Common, "title", "Common Song"),
            MetadataItem12::text12(KeySpace12::ITunes, "©ART", "The Band"),
            MetadataItem12::text12(KeySpace12::Id3, "TIT2", "ID3 Song"),
            MetadataItem12 {
                key_space: KeySpace12::ITunes,
                key: "trkn".to_string(),
                value: MetaValue12::Pair(3, 12),
                language: None,
            },
        ];
        let titles = extract_metadata12(&items, KeySpace12::ITunes, "©nam");
        assert_eq!(titles.len(), 1);
        assert_eq!(meta_text12(titles[0]), Some("iTunes Song"));

        let common = common_metadata12(&items);
        let titles = extract_metadata12(&common, KeySpace12::Common, "title");
        assert_eq!(titles.len(), 1);
        assert_eq!(meta_text12(titles[0]), Some("Common Song"));
        let artists = extract_metadata12(&common, KeySpace12::Common, "artist");
        assert_eq!(meta_text12(artists[0]), Some("The Band"));
        let tracks = extract_metadata12(&common, KeySpace12::Common, "trackNumber");
        assert_eq!(tracks[0].value, MetaValue12::Pair(3, 12));
        // ID3 items do not map into common metadata.
        assert!(common.iter().all(|i| i.key != "TIT2"));
    }

    #[test]
    fn metadata_language_selection() {
        let mk = |lang: Option<&str>, val: &str| MetadataItem12 {
            key_space: KeySpace12::Common,
            key: "title".to_string(),
            value: MetaValue12::Text(val.to_string()),
            language: lang.map(|s| s.to_string()),
        };
        let items = vec![
            mk(Some("en"), "English"),
            mk(Some("en-US"), "American"),
            mk(Some("fr"), "French"),
            mk(None, "Untagged"),
        ];
        let refs: Vec<&MetadataItem12> = items.iter().collect();
        assert_eq!(
            meta_text12(metadata_for_language12(&refs, "en-US").unwrap()),
            Some("American")
        );
        assert_eq!(
            meta_text12(metadata_for_language12(&refs, "en-GB").unwrap()),
            Some("English")
        );
        assert_eq!(
            meta_text12(metadata_for_language12(&refs, "fr").unwrap()),
            Some("French")
        );
        assert_eq!(
            meta_text12(metadata_for_language12(&refs, "de").unwrap()),
            Some("Untagged")
        );
    }

    #[test]
    fn pair_data_parsing() {
        assert_eq!(parse_pair_data12(&[0, 0, 0, 3, 0, 12]).unwrap(), (3, 12));
        assert_eq!(parse_pair_data12(&[0, 0, 1, 0, 2, 0]).unwrap(), (256, 512));
        assert!(parse_pair_data12(&[0, 0, 1]).is_err());
    }

    fn formats12() -> Vec<DeviceFormat12> {
        vec![
            DeviceFormat12 { width: 640, height: 480, min_fps: 1.0, max_fps: 30.0 },
            DeviceFormat12 { width: 1280, height: 720, min_fps: 1.0, max_fps: 30.0 },
            DeviceFormat12 { width: 1920, height: 1080, min_fps: 1.0, max_fps: 30.0 },
            DeviceFormat12 { width: 1920, height: 1080, min_fps: 1.0, max_fps: 60.0 },
        ]
    }

    #[test]
    fn preset_negotiation_picks_least_excess() {
        let formats = formats12();
        let f = negotiate_format12(CapturePreset12::Hd720p, &formats).unwrap();
        assert_eq!((f.width, f.height), (1280, 720));
        let f = negotiate_format12(CapturePreset12::Hd1080p, &formats).unwrap();
        assert_eq!(f.max_fps, 60.0);
        assert!(negotiate_format12(CapturePreset12::Hd4k, &formats).is_none());
        // Fallback ladder: 4K request lands on 1080p.
        let (preset, chosen) =
            negotiate_preset12(CapturePreset12::Hd4k, &[formats.clone()]).unwrap();
        assert_eq!(preset, CapturePreset12::Hd1080p);
        assert_eq!(chosen.len(), 1);
        // A second device capped at 720p pulls the session down.
        let capped = vec![DeviceFormat12 {
            width: 1280,
            height: 720,
            min_fps: 1.0,
            max_fps: 30.0,
        }];
        let (preset, _) =
            negotiate_preset12(CapturePreset12::Hd1080p, &[formats, capped]).unwrap();
        assert_eq!(preset, CapturePreset12::Hd720p);
    }

    #[test]
    fn session_configuration_batching() {
        let mut session = CaptureSession12::new12(vec![formats12()]).unwrap();
        assert_eq!(session.preset, CapturePreset12::High);
        session.begin_configuration12();
        session.set_preset12(CapturePreset12::Hd4k).unwrap();
        // Unsupported staged preset refuses the commit.
        assert!(session.commit_configuration12().is_err());
        assert_eq!(session.preset, CapturePreset12::High);
        session.begin_configuration12();
        session.set_preset12(CapturePreset12::Vga640x480).unwrap();
        session.commit_configuration12().unwrap();
        assert_eq!(session.preset, CapturePreset12::Vga640x480);
        assert_eq!(session.formats[0].width, 640);
        assert!(session.commit_configuration12().is_err());
        // Outside a block, unsupported presets fall back.
        session.set_preset12(CapturePreset12::Hd4k).unwrap();
        assert_eq!(session.preset, CapturePreset12::Hd1080p);
        session.start_running12();
        assert!(session.running);
        session.stop_running12();
        assert!(!session.running);
    }

    #[test]
    fn timecode_non_drop_round_trip() {
        let tc = Timecode12::new12(1, 0, 0, 0, 30, false).unwrap();
        assert_eq!(tc.frame_number12(), 108_000);
        assert_eq!(
            Timecode12::from_frame_number12(108_000, 30, false).unwrap(),
            tc
        );
        let tc = Timecode12::new12(0, 0, 59, 29, 30, false).unwrap();
        let next = tc.add_frames12(1).unwrap();
        assert_eq!(next.format12(), "00:01:00:00");
        let back = next.add_frames12(-1).unwrap();
        assert_eq!(back, tc);
        assert!(Timecode12::new12(0, 0, 0, 30, 30, false).is_err());
        assert!(Timecode12::new12(24, 0, 0, 0, 30, false).is_err());
    }

    #[test]
    fn timecode_drop_frame_numbering() {
        let tc = Timecode12::new12(0, 1, 0, 2, 30, true).unwrap();
        assert_eq!(tc.frame_number12(), 1800);
        assert_eq!(
            Timecode12::from_frame_number12(1800, 30, true).unwrap(),
            tc
        );
        let tc10 = Timecode12::new12(0, 10, 0, 0, 30, true).unwrap();
        assert_eq!(tc10.frame_number12(), 17_982);
        // Dropped numbers are refused; tenth minutes keep them.
        assert!(Timecode12::new12(0, 1, 0, 0, 30, true).is_err());
        assert!(Timecode12::new12(0, 1, 0, 1, 30, true).is_err());
        assert!(Timecode12::new12(0, 10, 0, 0, 30, true).is_ok());
        assert!(Timecode12::new12(0, 1, 0, 0, 25, true).is_err());
        // Crossing a minute boundary skips the dropped labels.
        let tc = Timecode12::new12(0, 0, 59, 29, 30, true).unwrap();
        assert_eq!(tc.add_frames12(1).unwrap().format12(), "00:01:00;02");
        // Day wrap.
        let tc = Timecode12::new12(23, 59, 59, 29, 30, true).unwrap();
        assert_eq!(tc.add_frames12(1).unwrap().format12(), "00:00:00;00");
    }

    #[test]
    fn timecode_sample_parse_and_format() {
        let tc = Timecode12::parse_sample12([0x81, 30, 15, 12], 30).unwrap();
        assert!(tc.drop_frame);
        assert_eq!(tc.format12(), "01:30:15;12");
        assert_eq!(tc.to_sample12(), [0x81, 30, 15, 12]);
        let tc = Timecode12::parse_sample12([1, 30, 15, 12], 25).unwrap();
        assert!(!tc.drop_frame);
        assert_eq!(tc.format12(), "01:30:15:12");
        assert!(Timecode12::parse_sample12([0x81, 30, 15, 12], 25).is_err());
    }
}
