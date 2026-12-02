//! Round 5 additions (Milestone 81): sample-buffer timing
//! (samples carrying presentation and decode timestamps, fed
//! in decode order through a reorder buffer that emits them
//! in presentation order once their decode time has passed,
//! the way B-frame reordering works), audio mixing with
//! per-input volume ramps (each input ramped over its own
//! sample range, summed with clipping counted), format
//! descriptions (an avcC-style H.264 configuration record and
//! an AAC AudioSpecificConfig parsed from bytes, with the
//! codec string derived), and capture format selection
//! (device formats with frame-rate ranges; the smallest
//! format covering a requested frame rate and size wins).

use crate::round4::RampCurve4;

#[derive(Debug, Clone, PartialEq)]
pub enum Round5Error {
    InvalidTiming(String),
    InvalidMix(String),
    InvalidFormat(String),
    InvalidCapture(String),
}

pub type Round5Result<T> = Result<T, Round5Error>;

// ---------- sample-buffer timing and reordering ----------

/// One sample with presentation/decode timestamps and a
/// duration, in seconds.
#[derive(Debug, Clone, PartialEq)]
pub struct SampleBuffer5 {
    pub pts: f64,
    pub dts: f64,
    pub duration: f64,
    pub payload: Vec<u8>,
}

impl SampleBuffer5 {
    pub fn new(pts: f64, dts: f64, duration: f64, payload: Vec<u8>) -> Round5Result<Self> {
        if duration <= 0.0 {
            return Err(Round5Error::InvalidTiming(
                "sample duration must be positive".to_string(),
            ));
        }
        if pts < dts {
            return Err(Round5Error::InvalidTiming(
                "presentation time cannot precede decode time".to_string(),
            ));
        }
        Ok(Self {
            pts,
            dts,
            duration,
            payload,
        })
    }

    /// The presentation end time.
    pub fn end_time(&self) -> f64 {
        self.pts + self.duration
    }

    /// Whether the sample is a sync (keyframe) sample in the
    /// reorder sense: it presents at its decode time.
    pub fn is_sync(&self) -> bool {
        self.pts == self.dts
    }
}

/// A reorder buffer: samples arrive in decode order (DTS
/// strictly increasing) and leave in presentation order. A
/// sample becomes emittable once every sample that could
/// present before it has been decoded, which this model
/// decides by the reorder depth: with depth `d`, a sample is
/// held until `d` later-decoding samples have arrived.
#[derive(Debug, Clone, PartialEq)]
pub struct ReorderBuffer5 {
    depth: usize,
    pending: Vec<SampleBuffer5>,
    last_dts: Option<f64>,
    pub emitted: u64,
    pub max_buffered: usize,
}

impl ReorderBuffer5 {
    pub fn new(depth: usize) -> Self {
        Self {
            depth,
            pending: Vec::new(),
            last_dts: None,
            emitted: 0,
            max_buffered: 0,
        }
    }

    /// Push one sample in decode order; returns the samples
    /// that became emittable, in presentation order.
    pub fn push5(&mut self, sample: SampleBuffer5) -> Round5Result<Vec<SampleBuffer5>> {
        if let Some(last) = self.last_dts {
            if sample.dts <= last {
                return Err(Round5Error::InvalidTiming(
                    "decode timestamps must strictly increase".to_string(),
                ));
            }
        }
        self.last_dts = Some(sample.dts);
        self.pending.push(sample);
        self.max_buffered = self.max_buffered.max(self.pending.len());
        let mut out = Vec::new();
        while self.pending.len() > self.depth {
            out.push(self.take_earliest());
        }
        self.emitted += out.len() as u64;
        Ok(out)
    }

    fn take_earliest(&mut self) -> SampleBuffer5 {
        let mut best = 0;
        for i in 1..self.pending.len() {
            if self.pending[i].pts < self.pending[best].pts {
                best = i;
            }
        }
        self.pending.remove(best)
    }

    /// Flush everything left, in presentation order.
    pub fn flush5(&mut self) -> Vec<SampleBuffer5> {
        let mut out = Vec::new();
        while !self.pending.is_empty() {
            out.push(self.take_earliest());
        }
        self.emitted += out.len() as u64;
        out
    }

    pub fn buffered(&self) -> usize {
        self.pending.len()
    }
}

/// The presentation timeline of a sample set: samples sorted
/// by PTS with gaps and overlaps reported.
pub fn timeline_report5(samples: &[SampleBuffer5]) -> (f64, Vec<(f64, f64)>, Vec<(f64, f64)>) {
    let mut sorted: Vec<&SampleBuffer5> = samples.iter().collect();
    sorted.sort_by(|a, b| a.pts.partial_cmp(&b.pts).unwrap());
    let mut gaps = Vec::new();
    let mut overlaps = Vec::new();
    let mut end = 0.0;
    for w in sorted.windows(2) {
        let cur_end = w[0].end_time();
        if w[1].pts > cur_end {
            gaps.push((cur_end, w[1].pts));
        } else if w[1].pts < cur_end {
            overlaps.push((w[1].pts, cur_end));
        }
    }
    if let Some(last) = sorted.last() {
        end = last.end_time();
    }
    (end, gaps, overlaps)
}

// ---------- audio mixing ----------

/// One mix input: samples plus a volume ramp applied over a
/// sample range (outside the range the nearer endpoint gain
/// holds).
#[derive(Debug, Clone, PartialEq)]
pub struct MixInput5 {
    pub samples: Vec<f32>,
    pub ramp_start: usize,
    pub ramp_end: usize,
    pub from_gain: f32,
    pub to_gain: f32,
    pub curve: RampCurve4,
}

impl MixInput5 {
    /// The gain at sample index `i`.
    pub fn gain_at5(&self, i: usize) -> f32 {
        if self.ramp_end <= self.ramp_start {
            return self.to_gain;
        }
        if i <= self.ramp_start {
            return self.from_gain;
        }
        if i >= self.ramp_end {
            return self.to_gain;
        }
        let t = (i - self.ramp_start) as f64 / (self.ramp_end - self.ramp_start) as f64;
        let shaped = self.curve.gain(t) as f32;
        self.from_gain + shaped * (self.to_gain - self.from_gain)
    }
}

/// The result of a mix: the summed samples and how many
/// clipped against full scale before clamping.
#[derive(Debug, Clone, PartialEq)]
pub struct MixResult5 {
    pub samples: Vec<f32>,
    pub clipped: usize,
    pub peak: f32,
}

/// Mix inputs into one buffer: each input's samples are
/// gained by its ramp and summed; the sum clamps to [-1, 1]
/// with clipped samples counted. The output length is the
/// longest input.
pub fn mix_inputs5(inputs: &[MixInput5]) -> Round5Result<MixResult5> {
    if inputs.is_empty() {
        return Err(Round5Error::InvalidMix(
            "a mix needs at least one input".to_string(),
        ));
    }
    let len = inputs.iter().map(|i| i.samples.len()).max().unwrap_or(0);
    let mut out = vec![0.0f32; len];
    for input in inputs {
        for (i, &sample) in input.samples.iter().enumerate() {
            out[i] += sample * input.gain_at5(i);
        }
    }
    let mut clipped = 0;
    let mut peak = 0.0f32;
    for s in out.iter_mut() {
        peak = peak.max(s.abs());
        if *s > 1.0 {
            *s = 1.0;
            clipped += 1;
        } else if *s < -1.0 {
            *s = -1.0;
            clipped += 1;
        }
    }
    Ok(MixResult5 {
        samples: out,
        clipped,
        peak,
    })
}

// ---------- format descriptions ----------

/// An H.264 format description parsed from an avcC-style
/// configuration record: version, profile, compatibility,
/// level, NAL length size, and the SPS/PPS payloads.
#[derive(Debug, Clone, PartialEq)]
pub struct AvcFormat5 {
    pub profile: u8,
    pub compatibility: u8,
    pub level: u8,
    pub nal_length_size: u8,
    pub sps: Vec<Vec<u8>>,
    pub pps: Vec<Vec<u8>>,
}

impl AvcFormat5 {
    /// Parse an avcC record. Layout: configurationVersion,
    /// AVCProfileIndication, profile_compatibility,
    /// AVCLevelIndication, 6 reserved bits + lengthSizeMinusOne
    /// (2 bits), 3 reserved bits + numOfSequenceParameterSets
    /// (5 bits), then length-prefixed SPS entries, a PPS count
    /// byte, then length-prefixed PPS entries.
    pub fn parse_avcc5(bytes: &[u8]) -> Round5Result<Self> {
        let bad = |msg: &str| Round5Error::InvalidFormat(msg.to_string());
        if bytes.len() < 7 {
            return Err(bad("avcC record too short"));
        }
        if bytes[0] != 1 {
            return Err(bad("unsupported avcC configuration version"));
        }
        let profile = bytes[1];
        let compatibility = bytes[2];
        let level = bytes[3];
        let nal_length_size = (bytes[4] & 0x03) + 1;
        let sps_count = (bytes[5] & 0x1f) as usize;
        let mut pos = 6;
        let mut sps = Vec::new();
        for _ in 0..sps_count {
            let (entry, next) = read_length_prefixed(bytes, pos)?;
            sps.push(entry);
            pos = next;
        }
        if pos >= bytes.len() {
            return Err(bad("avcC record missing PPS count"));
        }
        let pps_count = bytes[pos] as usize;
        pos += 1;
        let mut pps = Vec::new();
        for _ in 0..pps_count {
            let (entry, next) = read_length_prefixed(bytes, pos)?;
            pps.push(entry);
            pos = next;
        }
        if sps.is_empty() || pps.is_empty() {
            return Err(bad("avcC record needs SPS and PPS"));
        }
        Ok(Self {
            profile,
            compatibility,
            level,
            nal_length_size,
            sps,
            pps,
        })
    }

    /// The codec string, e.g. "avc1.640028" for High profile
    /// level 4.0.
    pub fn codec_string5(&self) -> String {
        format!(
            "avc1.{:02x}{:02x}{:02x}",
            self.profile, self.compatibility, self.level
        )
    }

    /// The profile name for the common profiles.
    pub fn profile_name5(&self) -> &'static str {
        match self.profile {
            66 => "Baseline",
            77 => "Main",
            88 => "Extended",
            100 => "High",
            110 => "High 10",
            122 => "High 4:2:2",
            244 => "High 4:4:4",
            _ => "Unknown",
        }
    }
}

fn read_length_prefixed(bytes: &[u8], pos: usize) -> Round5Result<(Vec<u8>, usize)> {
    if pos + 2 > bytes.len() {
        return Err(Round5Error::InvalidFormat(
            "truncated length prefix".to_string(),
        ));
    }
    let len = u16::from_be_bytes([bytes[pos], bytes[pos + 1]]) as usize;
    let start = pos + 2;
    if start + len > bytes.len() {
        return Err(Round5Error::InvalidFormat(
            "parameter set overruns the record".to_string(),
        ));
    }
    Ok((bytes[start..start + len].to_vec(), start + len))
}

/// An AAC format description parsed from an
/// AudioSpecificConfig: audio object type, sampling frequency
/// index, and channel configuration.
#[derive(Debug, Clone, PartialEq)]
pub struct AacFormat5 {
    pub object_type: u8,
    pub sample_rate: u32,
    pub channels: u8,
}

const AAC_SAMPLE_RATES: [u32; 13] = [
    96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350,
];

impl AacFormat5 {
    /// Parse the first two bytes of an AudioSpecificConfig:
    /// 5 bits object type, 4 bits sampling index, 4 bits
    /// channel configuration.
    pub fn parse_asc5(bytes: &[u8]) -> Round5Result<Self> {
        if bytes.len() < 2 {
            return Err(Round5Error::InvalidFormat(
                "AudioSpecificConfig too short".to_string(),
            ));
        }
        let bits = ((bytes[0] as u16) << 8) | bytes[1] as u16;
        let object_type = (bits >> 11) as u8;
        let rate_index = ((bits >> 7) & 0x0f) as usize;
        let channels = ((bits >> 3) & 0x0f) as u8;
        if object_type == 0 || object_type == 31 {
            return Err(Round5Error::InvalidFormat(
                "unsupported AAC object type".to_string(),
            ));
        }
        if rate_index >= AAC_SAMPLE_RATES.len() {
            return Err(Round5Error::InvalidFormat(
                "explicit sample rate not supported here".to_string(),
            ));
        }
        if channels == 0 || channels > 7 {
            return Err(Round5Error::InvalidFormat(
                "invalid channel configuration".to_string(),
            ));
        }
        Ok(Self {
            object_type,
            sample_rate: AAC_SAMPLE_RATES[rate_index],
            channels,
        })
    }

    pub fn object_type_name5(&self) -> &'static str {
        match self.object_type {
            1 => "AAC Main",
            2 => "AAC LC",
            3 => "AAC SSR",
            4 => "AAC LTP",
            5 => "SBR",
            _ => "Unknown",
        }
    }

    /// The codec string, e.g. "mp4a.40.2" for AAC LC.
    pub fn codec_string5(&self) -> String {
        format!("mp4a.40.{}", self.object_type)
    }
}

// ---------- capture format selection ----------

/// One capture device format: dimensions, pixel format, and
/// the frame-rate range it supports.
#[derive(Debug, Clone, PartialEq)]
pub struct CaptureFormat5 {
    pub width: u32,
    pub height: u32,
    pub pixel_format: String,
    pub min_fps: f64,
    pub max_fps: f64,
    pub binned: bool,
}

impl CaptureFormat5 {
    pub fn new(
        width: u32,
        height: u32,
        pixel_format: &str,
        min_fps: f64,
        max_fps: f64,
    ) -> Round5Result<Self> {
        if width == 0 || height == 0 {
            return Err(Round5Error::InvalidCapture(
                "format dimensions must be positive".to_string(),
            ));
        }
        if min_fps <= 0.0 || max_fps < min_fps {
            return Err(Round5Error::InvalidCapture(
                "frame-rate range is invalid".to_string(),
            ));
        }
        Ok(Self {
            width,
            height,
            pixel_format: pixel_format.to_string(),
            min_fps,
            max_fps,
            binned: false,
        })
    }

    pub fn pixels(&self) -> u64 {
        self.width as u64 * self.height as u64
    }

    pub fn supports_fps5(&self, fps: f64) -> bool {
        fps >= self.min_fps && fps <= self.max_fps
    }
}

/// Select a capture format: among formats supporting `fps`
/// and at least `min_width` x `min_height`, the smallest by
/// pixel count wins (binned formats lose ties to full-readout
/// ones). Returns the index into `formats`.
pub fn select_format5(
    formats: &[CaptureFormat5],
    fps: f64,
    min_width: u32,
    min_height: u32,
) -> Round5Result<usize> {
    let mut best: Option<usize> = None;
    for (i, format) in formats.iter().enumerate() {
        if !format.supports_fps5(fps) || format.width < min_width || format.height < min_height {
            continue;
        }
        best = Some(match best {
            None => i,
            Some(b) => {
                let current = &formats[b];
                if format.pixels() < current.pixels()
                    || (format.pixels() == current.pixels() && current.binned && !format.binned)
                {
                    i
                } else {
                    b
                }
            }
        });
    }
    best.ok_or_else(|| {
        Round5Error::InvalidCapture("no format covers the request".to_string())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(pts: f64, dts: f64) -> SampleBuffer5 {
        SampleBuffer5::new(pts, dts, 1.0, vec![pts as u8]).unwrap()
    }

    #[test]
    fn reorder_buffer_emits_presentation_order() {
        // Decode order: I0 (pts 0), P3 (pts 3), B1 (pts 1),
        // B2 (pts 2), P6 (pts 6), B4 (pts 4), B5 (pts 5).
        // DTS runs two frames behind PTS (the usual B-frame
        // shift), so every PTS is at or after its DTS.
        let decode_order = [
            (0.0, -2.0),
            (3.0, -1.0),
            (1.0, 0.0),
            (2.0, 1.0),
            (6.0, 2.0),
            (4.0, 3.0),
            (5.0, 4.0),
        ];
        let mut buffer = ReorderBuffer5::new(2);
        let mut emitted_pts = Vec::new();
        for (pts, dts) in decode_order {
            for out in buffer.push5(sample(pts, dts)).unwrap() {
                emitted_pts.push(out.pts);
            }
        }
        for out in buffer.flush5() {
            emitted_pts.push(out.pts);
        }
        assert_eq!(emitted_pts, vec![0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0]);
        assert_eq!(buffer.emitted, 7);
        // Depth 2 holds at most 3 samples.
        assert_eq!(buffer.max_buffered, 3);
    }

    #[test]
    fn reorder_buffer_validates_timing() {
        let mut buffer = ReorderBuffer5::new(1);
        buffer.push5(sample(0.0, 0.0)).unwrap();
        // DTS must strictly increase.
        assert!(buffer.push5(sample(1.0, 0.0)).is_err());
        // PTS before DTS is invalid at construction.
        assert!(SampleBuffer5::new(0.0, 1.0, 1.0, vec![]).is_err());
        assert!(SampleBuffer5::new(1.0, 1.0, 0.0, vec![]).is_err());
        assert!(sample(2.0, 2.0).is_sync());
        assert!(!sample(3.0, 2.0).is_sync());
    }

    #[test]
    fn timeline_reports_gaps_and_overlaps() {
        let samples = vec![
            SampleBuffer5::new(0.0, 0.0, 2.0, vec![]).unwrap(),
            SampleBuffer5::new(3.0, 3.0, 1.0, vec![]).unwrap(),
            SampleBuffer5::new(3.5, 3.5, 2.0, vec![]).unwrap(),
        ];
        let (end, gaps, overlaps) = timeline_report5(&samples);
        assert_eq!(end, 5.5);
        assert_eq!(gaps, vec![(2.0, 3.0)]);
        assert_eq!(overlaps, vec![(3.5, 4.0)]);
    }

    #[test]
    fn mix_applies_ramps_and_counts_clipping() {
        let a = MixInput5 {
            samples: vec![0.5, 0.5, 0.5, 0.5],
            ramp_start: 0,
            ramp_end: 4,
            from_gain: 0.0,
            to_gain: 1.0,
            curve: RampCurve4::Linear,
        };
        let b = MixInput5 {
            samples: vec![0.75, 0.75, 0.75, 0.75],
            ramp_start: 0,
            ramp_end: 0,
            from_gain: 1.0,
            to_gain: 1.0,
            curve: RampCurve4::Linear,
        };
        // Gains for a: 0, 0.25, 0.5, 0.75 -> contributions
        // 0, 0.125, 0.25, 0.375. Sums: 0.75, 0.875, 1.0, 1.125.
        let result = mix_inputs5(&[a, b]).unwrap();
        assert!((result.samples[0] - 0.75).abs() < 1e-6);
        assert!((result.samples[1] - 0.875).abs() < 1e-6);
        assert!((result.samples[2] - 1.0).abs() < 1e-6);
        assert!((result.samples[3] - 1.0).abs() < 1e-6);
        assert_eq!(result.clipped, 1);
        assert!((result.peak - 1.125).abs() < 1e-6);
        assert!(mix_inputs5(&[]).is_err());
    }

    #[test]
    fn mix_gain_holds_outside_the_ramp() {
        let input = MixInput5 {
            samples: vec![1.0; 8],
            ramp_start: 2,
            ramp_end: 6,
            from_gain: 0.2,
            to_gain: 0.6,
            curve: RampCurve4::Linear,
        };
        assert!((input.gain_at5(0) - 0.2).abs() < 1e-6);
        assert!((input.gain_at5(2) - 0.2).abs() < 1e-6);
        assert!((input.gain_at5(4) - 0.4).abs() < 1e-6);
        assert!((input.gain_at5(6) - 0.6).abs() < 1e-6);
        assert!((input.gain_at5(7) - 0.6).abs() < 1e-6);
    }

    #[test]
    fn avcc_parses_and_names_the_codec() {
        // High profile (100), compat 0x00, level 40 (4.0),
        // lengthSizeMinusOne 3 (4-byte lengths), one SPS of
        // 4 bytes, one PPS of 2 bytes.
        let bytes: Vec<u8> = vec![
            1, 100, 0, 40, 0xff, 0xe1, // header
            0, 4, 0x67, 0x64, 0x00, 0x28, // SPS
            1, // PPS count
            0, 2, 0x68, 0xee, // PPS
        ];
        let format = AvcFormat5::parse_avcc5(&bytes).unwrap();
        assert_eq!(format.profile, 100);
        assert_eq!(format.level, 40);
        assert_eq!(format.nal_length_size, 4);
        assert_eq!(format.sps.len(), 1);
        assert_eq!(format.sps[0], vec![0x67, 0x64, 0x00, 0x28]);
        assert_eq!(format.pps[0], vec![0x68, 0xee]);
        assert_eq!(format.codec_string5(), "avc1.640028");
        assert_eq!(format.profile_name5(), "High");
        // Truncated and bad-version records error.
        assert!(AvcFormat5::parse_avcc5(&bytes[..8]).is_err());
        let mut bad = bytes.clone();
        bad[0] = 2;
        assert!(AvcFormat5::parse_avcc5(&bad).is_err());
    }

    #[test]
    fn aac_config_parses() {
        // AAC LC (2), 44100 Hz (index 4), stereo (2):
        // bits: 00010 0100 0010 -> 0x1210.
        let format = AacFormat5::parse_asc5(&[0x12, 0x10]).unwrap();
        assert_eq!(format.object_type, 2);
        assert_eq!(format.sample_rate, 44100);
        assert_eq!(format.channels, 2);
        assert_eq!(format.object_type_name5(), "AAC LC");
        assert_eq!(format.codec_string5(), "mp4a.40.2");
        // 48000 Hz mono LC: 00010 0011 0001 -> 0x1188.
        let mono = AacFormat5::parse_asc5(&[0x11, 0x88]).unwrap();
        assert_eq!(mono.sample_rate, 48000);
        assert_eq!(mono.channels, 1);
        assert!(AacFormat5::parse_asc5(&[0x12]).is_err());
    }

    #[test]
    fn capture_format_selection_picks_smallest_covering() {
        let formats = vec![
            CaptureFormat5::new(3840, 2160, "420f", 1.0, 30.0).unwrap(),
            CaptureFormat5::new(1920, 1080, "420f", 1.0, 60.0).unwrap(),
            CaptureFormat5::new(1280, 720, "420f", 1.0, 240.0).unwrap(),
            CaptureFormat5::new(1920, 1080, "420v", 1.0, 30.0).unwrap(),
        ];
        // 60 fps at 1080p: only the 1920x1080 60fps format.
        assert_eq!(select_format5(&formats, 60.0, 1920, 1080).unwrap(), 1);
        // 30 fps at 720p minimum: the 720p format is smallest.
        assert_eq!(select_format5(&formats, 30.0, 1280, 720).unwrap(), 2);
        // 240 fps slow motion: only the 720p format.
        assert_eq!(select_format5(&formats, 240.0, 640, 480).unwrap(), 2);
        // 4K at 60 fps: nothing covers it.
        assert!(select_format5(&formats, 60.0, 3840, 2160).is_err());
        // Binned loses a tie to full readout.
        let mut binned = CaptureFormat5::new(1920, 1080, "420f", 1.0, 60.0).unwrap();
        binned.binned = true;
        let pair = vec![binned, formats[1].clone()];
        assert_eq!(select_format5(&pair, 60.0, 1920, 1080).unwrap(), 1);
    }
}
