//! Round 4 additions (Milestone 77): reader output conversion
//! (video frames converted between RGB24, RGBA32, BGRA32, and
//! gray8 with exact byte math, plus sample counts over a time
//! range), seek planning (tolerance windows landing on exact
//! frame indices, keyframe snapping when the tolerance allows),
//! audio volume ramps (linear and equal-power ramps over real
//! samples), and capture presets (preset frame sizes and
//! aspect-fill crop rectangles). Frames stay synthetic and
//! deterministic; no codec or camera runs here.

use crate::video::{AVVideoTrack, VideoFrame};

#[derive(Debug, Clone, PartialEq)]
pub enum Round4Error {
    InvalidFormat(String),
    InvalidSeek(String),
    InvalidRamp(String),
    InvalidPreset(String),
}

pub type Round4Result<T> = Result<T, Round4Error>;

// ---------- reader output conversion ----------

/// A pixel format a reader output can request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelFormat4 {
    Rgb24,
    Rgba32,
    Bgra32,
    Gray8,
}

impl PixelFormat4 {
    pub fn bytes_per_pixel(&self) -> usize {
        match self {
            PixelFormat4::Rgb24 => 3,
            PixelFormat4::Rgba32 | PixelFormat4::Bgra32 => 4,
            PixelFormat4::Gray8 => 1,
        }
    }
}

/// Convert one RGB24 frame to `format`. Gray uses Rec. 601
/// luma with rounding: (299R + 587G + 114B + 500) / 1000.
pub fn convert_frame4(frame: &VideoFrame, format: PixelFormat4) -> Round4Result<Vec<u8>> {
    let count = frame.width as usize * frame.height as usize;
    if frame.pixels.len() != count * 3 {
        return Err(Round4Error::InvalidFormat(
            "source frame must hold width*height RGB pixels".to_string(),
        ));
    }
    let mut out = Vec::with_capacity(count * format.bytes_per_pixel());
    for px in frame.pixels.chunks_exact(3) {
        let (r, g, b) = (px[0], px[1], px[2]);
        match format {
            PixelFormat4::Rgb24 => out.extend_from_slice(&[r, g, b]),
            PixelFormat4::Rgba32 => out.extend_from_slice(&[r, g, b, 255]),
            PixelFormat4::Bgra32 => out.extend_from_slice(&[b, g, r, 255]),
            PixelFormat4::Gray8 => {
                let luma = (299 * r as u32 + 587 * g as u32 + 114 * b as u32 + 500) / 1000;
                out.push(luma as u8);
            }
        }
    }
    Ok(out)
}

/// How many samples a reader produces for `track` over the
/// half-open time range [start, end): frames whose presentation
/// time falls in the range. An empty or reversed range is an
/// error; the range clamps to the track duration.
pub fn sample_count4(track: &AVVideoTrack, start: f64, end: f64) -> Round4Result<usize> {
    if !(end > start) || start < 0.0 {
        return Err(Round4Error::InvalidFormat(
            "time range must be non-empty and start at or after zero".to_string(),
        ));
    }
    if track.frame_rate <= 0.0 || track.frame_count == 0 {
        return Ok(0);
    }
    let first = (start * track.frame_rate).ceil() as i64;
    let last = (end * track.frame_rate).ceil() as i64;
    let first = first.max(0);
    let last = last.min(track.frame_count as i64);
    Ok((last - first).max(0) as usize)
}

/// Read every frame in [start, end) converted to `format`,
/// returning (frame index, bytes) pairs in presentation order.
pub fn read_range4(
    track: &AVVideoTrack,
    start: f64,
    end: f64,
    format: PixelFormat4,
) -> Round4Result<Vec<(u32, Vec<u8>)>> {
    let count = sample_count4(track, start, end)?;
    if count == 0 {
        return Ok(Vec::new());
    }
    let first = ((start * track.frame_rate).ceil() as u32).min(track.frame_count as u32);
    let mut out = Vec::with_capacity(count);
    for index in first..first + count as u32 {
        let frame = track
            .frame_at(index)
            .map_err(|e| Round4Error::InvalidFormat(format!("frame {index}: {e:?}")))?;
        out.push((index, convert_frame4(&frame, format)?));
    }
    Ok(out)
}

// ---------- seek planning ----------

/// A planned seek: the frame to land on and its time.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SeekPlan4 {
    pub frame_index: u32,
    pub frame_time: f64,
    /// True when the landing frame is a keyframe the seek
    /// snapped to inside the tolerance window.
    pub snapped_to_keyframe: bool,
}

/// Plan a seek to `target` seconds with tolerances, the way
/// AVPlayerItem seek(to:toleranceBefore:toleranceAfter:) lands:
/// the acceptable window is [target - before, target + after];
/// inside it the seek prefers the nearest keyframe (every
/// `keyframe_interval` frames, frame 0 always a keyframe);
/// with zero tolerances it lands on the frame covering the
/// target exactly. The window clamps to the track.
pub fn plan_seek4(
    track: &AVVideoTrack,
    target: f64,
    tolerance_before: f64,
    tolerance_after: f64,
    keyframe_interval: u32,
) -> Round4Result<SeekPlan4> {
    if track.frame_count == 0 || track.frame_rate <= 0.0 {
        return Err(Round4Error::InvalidSeek("track has no frames".to_string()));
    }
    if tolerance_before < 0.0 || tolerance_after < 0.0 {
        return Err(Round4Error::InvalidSeek(
            "tolerances must be non-negative".to_string(),
        ));
    }
    if keyframe_interval == 0 {
        return Err(Round4Error::InvalidSeek(
            "keyframe interval must be positive".to_string(),
        ));
    }
    let last = track.frame_count as u32 - 1;
    let target_frame = ((target * track.frame_rate).floor() as i64).clamp(0, last as i64) as u32;
    let window_first = (((target - tolerance_before) * track.frame_rate).ceil() as i64)
        .clamp(0, last as i64) as u32;
    let window_last = (((target + tolerance_after) * track.frame_rate).floor() as i64)
        .clamp(0, last as i64) as u32;
    // Nearest keyframe inside the window, ties to the earlier.
    let mut best: Option<u32> = None;
    let mut keyframe = (window_first / keyframe_interval) * keyframe_interval;
    if keyframe < window_first {
        keyframe += keyframe_interval;
    }
    while keyframe <= window_last {
        let better = match best {
            None => true,
            Some(current) => {
                let d_new = (keyframe as i64 - target_frame as i64).abs();
                let d_cur = (current as i64 - target_frame as i64).abs();
                d_new < d_cur
            }
        };
        if better {
            best = Some(keyframe);
        }
        keyframe += keyframe_interval;
    }
    let (frame_index, snapped) = match best {
        Some(k) => (k, k != target_frame || target_frame % keyframe_interval == 0),
        None => (target_frame, target_frame % keyframe_interval == 0),
    };
    Ok(SeekPlan4 {
        frame_index,
        frame_time: frame_index as f64 / track.frame_rate,
        snapped_to_keyframe: snapped,
    })
}

// ---------- volume ramps ----------

/// A volume ramp shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RampCurve4 {
    Linear,
    /// Constant-power crossfade curve: gain follows cos/sin so
    /// the summed power of a fade pair stays flat.
    EqualPower,
}

impl RampCurve4 {
    /// The gain at normalized position `t` in 0..=1 for a ramp
    /// from 0 to 1.
    pub fn gain(&self, t: f64) -> f64 {
        let t = t.clamp(0.0, 1.0);
        match self {
            RampCurve4::Linear => t,
            RampCurve4::EqualPower => (t * std::f64::consts::FRAC_PI_2).sin(),
        }
    }
}

/// Apply a volume ramp to `samples`: the gain moves from
/// `from` to `to` across the whole buffer following `curve`
/// (the curve shapes the 0..1 progress, then maps onto
/// from..to). An empty buffer is an error.
pub fn apply_ramp4(
    samples: &[f32],
    from: f32,
    to: f32,
    curve: RampCurve4,
) -> Round4Result<Vec<f32>> {
    if samples.is_empty() {
        return Err(Round4Error::InvalidRamp(
            "ramp needs at least one sample".to_string(),
        ));
    }
    let n = samples.len();
    Ok(samples
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let t = if n == 1 {
                1.0
            } else {
                i as f64 / (n - 1) as f64
            };
            let gain = from as f64 + (to as f64 - from as f64) * curve.gain(t);
            (*s as f64 * gain) as f32
        })
        .collect())
}

/// Crossfade two buffers of equal length: `a` fades out while
/// `b` fades in. EqualPower keeps the summed power flat;
/// Linear sums to a constant gain. Lengths must match.
pub fn crossfade4(a: &[f32], b: &[f32], curve: RampCurve4) -> Round4Result<Vec<f32>> {
    if a.len() != b.len() || a.is_empty() {
        return Err(Round4Error::InvalidRamp(
            "crossfade buffers must share a non-zero length".to_string(),
        ));
    }
    let n = a.len();
    Ok((0..n)
        .map(|i| {
            let t = if n == 1 {
                1.0
            } else {
                i as f64 / (n - 1) as f64
            };
            let (gain_a, gain_b) = match curve {
                RampCurve4::Linear => (1.0 - t, t),
                RampCurve4::EqualPower => (
                    (t * std::f64::consts::FRAC_PI_2).cos(),
                    (t * std::f64::consts::FRAC_PI_2).sin(),
                ),
            };
            (a[i] as f64 * gain_a + b[i] as f64 * gain_b) as f32
        })
        .collect())
}

// ---------- capture presets ----------

/// An AVCaptureSession preset with its frame size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapturePreset4 {
    Photo,
    High,
    Medium,
    Low,
    Cif352x288,
    Vga640x480,
    Hd1280x720,
    Hd1920x1080,
    Hd4k3840x2160,
}

impl CapturePreset4 {
    pub fn size(&self) -> (u32, u32) {
        match self {
            CapturePreset4::Photo => (4032, 3024),
            CapturePreset4::High => (1920, 1080),
            CapturePreset4::Medium => (640, 480),
            CapturePreset4::Low => (192, 144),
            CapturePreset4::Cif352x288 => (352, 288),
            CapturePreset4::Vga640x480 => (640, 480),
            CapturePreset4::Hd1280x720 => (1280, 720),
            CapturePreset4::Hd1920x1080 => (1920, 1080),
            CapturePreset4::Hd4k3840x2160 => (3840, 2160),
        }
    }

    pub fn aspect_ratio(&self) -> f64 {
        let (w, h) = self.size();
        w as f64 / h as f64
    }

    /// The largest centered crop of this preset's frame with
    /// aspect `target_aspect` (width/height), as
    /// (x, y, width, height). Aspect-fill preview math.
    pub fn aspect_fill_crop4(&self, target_aspect: f64) -> Round4Result<(u32, u32, u32, u32)> {
        if !(target_aspect > 0.0) {
            return Err(Round4Error::InvalidPreset(
                "target aspect must be positive".to_string(),
            ));
        }
        let (w, h) = self.size();
        let current = w as f64 / h as f64;
        let (crop_w, crop_h) = if current > target_aspect {
            // Too wide: crop the sides.
            ((h as f64 * target_aspect).floor() as u32, h)
        } else {
            (w, (w as f64 / target_aspect).floor() as u32)
        };
        let crop_w = crop_w.max(1).min(w);
        let crop_h = crop_h.max(1).min(h);
        Ok(((w - crop_w) / 2, (h - crop_h) / 2, crop_w, crop_h))
    }

    /// Frame byte size in RGB24 at this preset.
    pub fn rgb24_bytes(&self) -> usize {
        let (w, h) = self.size();
        w as usize * h as usize * 3
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track() -> AVVideoTrack {
        // 30 fps, 300 frames, 10 seconds.
        AVVideoTrack::new(1, 30.0, 4, 2, 300)
    }

    #[test]
    fn frame_conversion_is_exact() {
        let frame = track().frame_at(1).unwrap();
        // Frame 1 pixel (0,0): [(7)%256, (13)%256, (29)%256].
        assert_eq!(frame.pixel(0, 0), Some([7, 13, 29]));
        let rgba = convert_frame4(&frame, PixelFormat4::Rgba32).unwrap();
        assert_eq!(rgba.len(), 4 * 2 * 4);
        assert_eq!(&rgba[0..4], &[7, 13, 29, 255]);
        let bgra = convert_frame4(&frame, PixelFormat4::Bgra32).unwrap();
        assert_eq!(&bgra[0..4], &[29, 13, 7, 255]);
        let gray = convert_frame4(&frame, PixelFormat4::Gray8).unwrap();
        // (299*7 + 587*13 + 114*29 + 500) / 1000 = 13032/1000 = 13.
        assert_eq!(gray[0], 13);
        let rgb = convert_frame4(&frame, PixelFormat4::Rgb24).unwrap();
        assert_eq!(rgb, frame.pixels);
        assert_eq!(PixelFormat4::Gray8.bytes_per_pixel(), 1);
    }

    #[test]
    fn sample_counts_follow_the_time_range() {
        let track = track();
        // [0, 1) at 30 fps: frames 0..30.
        assert_eq!(sample_count4(&track, 0.0, 1.0).unwrap(), 30);
        // [0.5, 1.0): frames 15..30.
        assert_eq!(sample_count4(&track, 0.5, 1.0).unwrap(), 15);
        // Past the end clamps: [9.5, 20) = frames 285..300.
        assert_eq!(sample_count4(&track, 9.5, 20.0).unwrap(), 15);
        assert!(sample_count4(&track, 1.0, 1.0).is_err());
        assert!(sample_count4(&track, -1.0, 1.0).is_err());

        let read = read_range4(&track, 0.5, 0.6, PixelFormat4::Gray8).unwrap();
        assert_eq!(read.len(), 3);
        assert_eq!(read[0].0, 15);
        assert_eq!(read[2].0, 17);
        assert_eq!(read[0].1.len(), 8);
    }

    #[test]
    fn seek_lands_exactly_with_zero_tolerance() {
        let track = track();
        let plan = plan_seek4(&track, 2.0, 0.0, 0.0, 30).unwrap();
        assert_eq!(plan.frame_index, 60);
        assert_eq!(plan.frame_time, 2.0);
        assert!(plan.snapped_to_keyframe);
        // 2.05s covers frame 61, not a keyframe.
        let plan = plan_seek4(&track, 2.05, 0.0, 0.0, 30).unwrap();
        assert_eq!(plan.frame_index, 61);
        assert!(!plan.snapped_to_keyframe);
    }

    #[test]
    fn seek_snaps_to_nearest_keyframe_in_window() {
        let track = track();
        // Target frame 100 (3.333s), tolerance ±0.5s: window
        // frames 85..115. Keyframes every 30: 90 and 120; 90 is
        // inside, 120 outside. Lands on 90.
        let plan = plan_seek4(&track, 100.0 / 30.0, 0.5, 0.5, 30).unwrap();
        assert_eq!(plan.frame_index, 90);
        assert!(plan.snapped_to_keyframe);
        // Tolerance only after: window 100..115 holds no
        // keyframe, lands on the target frame.
        let plan = plan_seek4(&track, 100.0 / 30.0, 0.0, 0.5, 30).unwrap();
        assert_eq!(plan.frame_index, 100);
        assert!(!plan.snapped_to_keyframe);
        // Past the end clamps to the last frame.
        let plan = plan_seek4(&track, 99.0, 0.0, 0.0, 30).unwrap();
        assert_eq!(plan.frame_index, 299);
        assert!(plan_seek4(&track, 1.0, -0.1, 0.0, 30).is_err());
        assert!(plan_seek4(&track, 1.0, 0.0, 0.0, 0).is_err());
    }

    #[test]
    fn linear_ramp_scales_samples_exactly() {
        let samples = vec![1.0f32; 5];
        let ramped = apply_ramp4(&samples, 0.0, 1.0, RampCurve4::Linear).unwrap();
        assert_eq!(ramped, vec![0.0, 0.25, 0.5, 0.75, 1.0]);
        let down = apply_ramp4(&samples, 1.0, 0.0, RampCurve4::Linear).unwrap();
        assert_eq!(down, vec![1.0, 0.75, 0.5, 0.25, 0.0]);
        // Partial range: 0.5 -> 1.0 midpoint is 0.75.
        let partial = apply_ramp4(&samples, 0.5, 1.0, RampCurve4::Linear).unwrap();
        assert_eq!(partial[2], 0.75);
        assert!(apply_ramp4(&[], 0.0, 1.0, RampCurve4::Linear).is_err());
    }

    #[test]
    fn equal_power_crossfade_keeps_power_flat() {
        let a = vec![1.0f32; 9];
        let b = vec![1.0f32; 9];
        let mixed = crossfade4(&a, &b, RampCurve4::EqualPower).unwrap();
        // At the midpoint both gains are sin/cos(pi/4) = 0.7071;
        // power = 0.5 + 0.5 = 1.
        let mid = mixed[4] as f64;
        assert!((mid - std::f64::consts::SQRT_2).abs() < 1e-6, "mid={mid}");
        assert_eq!(mixed[0], 1.0);
        assert_eq!(mixed[8], 1.0);
        let linear = crossfade4(&a, &b, RampCurve4::Linear).unwrap();
        assert!(linear.iter().all(|v| (*v - 1.0).abs() < 1e-6));
        assert!(crossfade4(&a, &[1.0], RampCurve4::Linear).is_err());
    }

    #[test]
    fn capture_presets_size_and_crop() {
        assert_eq!(CapturePreset4::Hd1920x1080.size(), (1920, 1080));
        assert_eq!(CapturePreset4::Low.size(), (192, 144));
        assert!((CapturePreset4::Hd1280x720.aspect_ratio() - 16.0 / 9.0).abs() < 1e-9);
        assert_eq!(CapturePreset4::Vga640x480.rgb24_bytes(), 640 * 480 * 3);
        // 16:9 frame cropped to 4:3: height stays 1080, width
        // 1440, x offset 240.
        let crop = CapturePreset4::Hd1920x1080.aspect_fill_crop4(4.0 / 3.0).unwrap();
        assert_eq!(crop, (240, 0, 1440, 1080));
        // 4:3 frame cropped to 16:9: width stays 640, height
        // 360, y offset 60.
        let crop = CapturePreset4::Vga640x480.aspect_fill_crop4(16.0 / 9.0).unwrap();
        assert_eq!(crop, (0, 60, 640, 360));
        // Same aspect crops nothing.
        let crop = CapturePreset4::Hd1280x720.aspect_fill_crop4(16.0 / 9.0).unwrap();
        assert_eq!(crop, (0, 0, 1280, 720));
        assert!(CapturePreset4::High.aspect_fill_crop4(0.0).is_err());
    }
}
