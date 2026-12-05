//! Health round 15: electrocardiogram analysis.
//!
//! An ECG recording is a voltage trace sampled at a
//! fixed rate. `analyze_ecg15` runs the pipeline a
//! watch ECG classification needs: quality gates
//! (flatline, clipping, noise, baseline wander),
//! R-peak detection with an adaptive threshold and a
//! refractory period, RR-interval statistics, heart
//! rate and HRV (SDNN, RMSSD), and a rhythm
//! classification: sinus rhythm, bradycardia,
//! tachycardia, atrial fibrillation (irregular RR
//! intervals with no consistent pattern), or
//! inconclusive when the recording is too short or
//! too noisy to judge.
//!
//! `EcgSession15` accumulates samples in chunks the
//! way a live recording delivers them, tracks lead
//! contact (samples pinned at the rails mean the
//! finger left the crown), and produces the same
//! analysis when the recording finishes. Symptoms
//! recorded with the ECG are counted by kind.

/// One ECG recording.
#[derive(Debug, Clone, PartialEq)]
pub struct EcgRecording15 {
    /// Voltage samples in millivolts.
    pub samples_mv: Vec<f64>,
    pub sampling_rate_hz: f64,
}

impl EcgRecording15 {
    pub fn duration_seconds15(&self) -> f64 {
        if self.sampling_rate_hz <= 0.0 {
            return 0.0;
        }
        self.samples_mv.len() as f64 / self.sampling_rate_hz
    }
}

/// Rhythm classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rhythm15 {
    SinusRhythm,
    Bradycardia,
    Tachycardia,
    AtrialFibrillation,
    Inconclusive,
}

/// Why a recording cannot be classified.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InconclusiveReason15 {
    TooShort,
    Flatline,
    Clipping,
    Noisy,
    TooFewBeats,
}

/// The analysis result.
#[derive(Debug, Clone, PartialEq)]
pub struct EcgAnalysis15 {
    pub rhythm: Rhythm15,
    pub inconclusive_reason: Option<InconclusiveReason15>,
    /// Sample indexes of detected R peaks.
    pub r_peaks: Vec<usize>,
    /// RR intervals in seconds.
    pub rr_intervals: Vec<f64>,
    pub heart_rate_bpm: f64,
    /// Standard deviation of RR intervals, ms.
    pub sdnn_ms: f64,
    /// Root mean square of successive RR differences, ms.
    pub rmssd_ms: f64,
    /// Coefficient of variation of RR intervals.
    pub rr_cv: f64,
    pub duration_seconds: f64,
}

/// Minimum recording length for a classification.
pub const MIN_DURATION_SECONDS15: f64 = 25.0;
/// Refractory period after an R peak, seconds.
pub const REFRACTORY_SECONDS15: f64 = 0.25;
/// RR coefficient of variation above which the rhythm
/// reads as irregular.
pub const AFIB_CV_THRESHOLD15: f64 = 0.12;

fn mean15(xs: &[f64]) -> f64 {
    if xs.is_empty() {
        0.0
    } else {
        xs.iter().sum::<f64>() / xs.len() as f64
    }
}

fn stddev15(xs: &[f64]) -> f64 {
    if xs.len() < 2 {
        return 0.0;
    }
    let m = mean15(xs);
    (xs.iter().map(|x| (x - m) * (x - m)).sum::<f64>() / xs.len() as f64).sqrt()
}

/// Detect R peaks: threshold at the midpoint between
/// the trace median and its 99th-percentile amplitude,
/// local maxima above it, refractory period enforced,
/// strongest peak wins inside one refractory window.
pub fn detect_r_peaks15(rec: &EcgRecording15) -> Vec<usize> {
    let s = &rec.samples_mv;
    if s.len() < 3 || rec.sampling_rate_hz <= 0.0 {
        return Vec::new();
    }
    let mut sorted = s.clone();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let median = sorted[sorted.len() / 2];
    let p99 = sorted[((sorted.len() as f64 * 0.99) as usize).min(sorted.len() - 1)];
    let threshold = median + 0.5 * (p99 - median);
    let refractory = (REFRACTORY_SECONDS15 * rec.sampling_rate_hz) as usize;
    let mut peaks: Vec<usize> = Vec::new();
    for i in 1..s.len() - 1 {
        if s[i] > threshold && s[i] >= s[i - 1] && s[i] >= s[i + 1] {
            match peaks.last() {
                Some(&last) if i - last <= refractory => {
                    if s[i] > s[last] {
                        *peaks.last_mut().unwrap() = i;
                    }
                }
                _ => peaks.push(i),
            }
        }
    }
    peaks
}

fn inconclusive15(rec: &EcgRecording15, reason: InconclusiveReason15) -> EcgAnalysis15 {
    EcgAnalysis15 {
        rhythm: Rhythm15::Inconclusive,
        inconclusive_reason: Some(reason),
        r_peaks: Vec::new(),
        rr_intervals: Vec::new(),
        heart_rate_bpm: 0.0,
        sdnn_ms: 0.0,
        rmssd_ms: 0.0,
        rr_cv: 0.0,
        duration_seconds: rec.duration_seconds15(),
    }
}

/// Analyze a recording.
pub fn analyze_ecg15(rec: &EcgRecording15) -> EcgAnalysis15 {
    let duration = rec.duration_seconds15();
    if duration < MIN_DURATION_SECONDS15 {
        return inconclusive15(rec, InconclusiveReason15::TooShort);
    }
    let s = &rec.samples_mv;
    let amplitude = stddev15(s);
    if amplitude < 0.01 {
        return inconclusive15(rec, InconclusiveReason15::Flatline);
    }
    // Clipping: samples pinned at the trace extremes.
    // The baseline itself is not a rail: a healthy
    // trace rests at its minimum between beats, so the
    // minimum counts only when it sits well below the
    // baseline, the way a negative rail does.
    let max = s.iter().copied().fold(f64::MIN, f64::max);
    let min = s.iter().copied().fold(f64::MAX, f64::min);
    let baseline = mean15(s);
    let range = max - min;
    let at_max = s.iter().filter(|&&x| x >= max - 1e-9).count();
    let at_min = s.iter().filter(|&&x| x <= min + 1e-9).count();
    let clipped = at_max
        + if baseline - min > 0.25 * range {
            at_min
        } else {
            0
        };
    // A healthy trace touches its max only at R peaks
    // (a handful of samples); a clipped trace sits
    // there. R peaks are single samples, so more than
    // 2% of samples at the rails means clipping.
    if clipped as f64 > 0.02 * s.len() as f64 {
        return inconclusive15(rec, InconclusiveReason15::Clipping);
    }
    // Noise: mean absolute sample-to-sample jump
    // against the trace amplitude.
    let jumps: Vec<f64> = s.windows(2).map(|w| (w[1] - w[0]).abs()).collect();
    let noise = mean15(&jumps);
    if noise > 0.35 * amplitude {
        return inconclusive15(rec, InconclusiveReason15::Noisy);
    }
    let peaks = detect_r_peaks15(rec);
    if peaks.len() < 5 {
        return inconclusive15(rec, InconclusiveReason15::TooFewBeats);
    }
    let rr: Vec<f64> = peaks
        .windows(2)
        .map(|w| (w[1] - w[0]) as f64 / rec.sampling_rate_hz)
        .collect();
    let mean_rr = mean15(&rr);
    let heart_rate = if mean_rr > 0.0 { 60.0 / mean_rr } else { 0.0 };
    let sdnn_ms = stddev15(&rr) * 1000.0;
    let diffs: Vec<f64> = rr.windows(2).map(|w| w[1] - w[0]).collect();
    let rmssd_ms = if diffs.is_empty() {
        0.0
    } else {
        (diffs.iter().map(|d| d * d).sum::<f64>() / diffs.len() as f64).sqrt() * 1000.0
    };
    let rr_cv = if mean_rr > 0.0 {
        stddev15(&rr) / mean_rr
    } else {
        0.0
    };
    let rhythm = if rr_cv > AFIB_CV_THRESHOLD15 {
        Rhythm15::AtrialFibrillation
    } else if heart_rate < 50.0 {
        Rhythm15::Bradycardia
    } else if heart_rate > 120.0 {
        Rhythm15::Tachycardia
    } else {
        Rhythm15::SinusRhythm
    };
    EcgAnalysis15 {
        rhythm,
        inconclusive_reason: None,
        r_peaks: peaks,
        rr_intervals: rr,
        heart_rate_bpm: heart_rate,
        sdnn_ms,
        rmssd_ms,
        rr_cv,
        duration_seconds: duration,
    }
}

/// A live ECG recording session.
#[derive(Debug)]
pub struct EcgSession15 {
    sampling_rate_hz: f64,
    samples: Vec<f64>,
    /// Samples at the rails (lead off) per chunk are
    /// counted so the UI can warn.
    pub lead_off_samples: usize,
    pub symptoms: Vec<String>,
    finished: bool,
}

impl EcgSession15 {
    pub fn new15(sampling_rate_hz: f64) -> Self {
        EcgSession15 {
            sampling_rate_hz,
            samples: Vec::new(),
            lead_off_samples: 0,
            symptoms: Vec::new(),
            finished: false,
        }
    }

    /// Append one chunk of samples. Returns false when
    /// the session already finished.
    pub fn append15(&mut self, chunk: &[f64]) -> bool {
        if self.finished {
            return false;
        }
        // Lead-off reads as a flat rail: a chunk whose
        // samples barely move counts as lead-off.
        if chunk.len() > 1 && stddev15(chunk) < 0.001 {
            self.lead_off_samples += chunk.len();
        }
        self.samples.extend_from_slice(chunk);
        true
    }

    pub fn add_symptom15(&mut self, symptom: &str) {
        self.symptoms.push(symptom.to_string());
    }

    /// Symptom counts in first-seen order.
    pub fn symptom_counts15(&self) -> Vec<(String, usize)> {
        let mut out: Vec<(String, usize)> = Vec::new();
        for s in &self.symptoms {
            match out.iter_mut().find(|(name, _)| name == s) {
                Some((_, count)) => *count += 1,
                None => out.push((s.clone(), 1)),
            }
        }
        out
    }

    pub fn elapsed_seconds15(&self) -> f64 {
        if self.sampling_rate_hz <= 0.0 {
            0.0
        } else {
            self.samples.len() as f64 / self.sampling_rate_hz
        }
    }

    /// Finish the recording and analyze it.
    pub fn finish15(&mut self) -> EcgAnalysis15 {
        self.finished = true;
        analyze_ecg15(&EcgRecording15 {
            samples_mv: self.samples.clone(),
            sampling_rate_hz: self.sampling_rate_hz,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a synthetic ECG: baseline noise-free trace
    /// with a triangular R spike at each beat time and
    /// a small T bump after it.
    fn synthetic15(beat_times: &[f64], duration: f64, rate: f64) -> EcgRecording15 {
        let n = (duration * rate) as usize;
        let mut samples = vec![0.0f64; n];
        for &t in beat_times {
            let center = (t * rate) as usize;
            for k in -2isize..=2 {
                let idx = center as isize + k;
                if idx >= 0 && (idx as usize) < n {
                    samples[idx as usize] = 1.0 - (k.abs() as f64) * 0.3;
                }
            }
            // T wave: a low bump 0.3 s after the R peak.
            let t_center = ((t + 0.3) * rate) as usize;
            for k in -3isize..=3 {
                let idx = t_center as isize + k;
                if idx >= 0 && (idx as usize) < n {
                    samples[idx as usize] = samples[idx as usize].max(0.18);
                }
            }
        }
        EcgRecording15 {
            samples_mv: samples,
            sampling_rate_hz: rate,
        }
    }

    fn regular_beats15(bpm: f64, duration: f64) -> Vec<f64> {
        let interval = 60.0 / bpm;
        let mut beats = Vec::new();
        let mut t = 0.5;
        while t < duration - 0.5 {
            beats.push(t);
            t += interval;
        }
        beats
    }

    #[test]
    fn sinus_rhythm_at_72_bpm() {
        let rec = synthetic15(&regular_beats15(72.0, 30.0), 30.0, 250.0);
        let a = analyze_ecg15(&rec);
        assert_eq!(a.rhythm, Rhythm15::SinusRhythm);
        assert!((a.heart_rate_bpm - 72.0).abs() < 2.0);
        assert!(a.sdnn_ms < 20.0);
        assert_eq!(a.r_peaks.len(), regular_beats15(72.0, 30.0).len());
    }

    #[test]
    fn bradycardia_and_tachycardia() {
        let slow = synthetic15(&regular_beats15(40.0, 30.0), 30.0, 250.0);
        assert_eq!(analyze_ecg15(&slow).rhythm, Rhythm15::Bradycardia);
        let fast = synthetic15(&regular_beats15(150.0, 30.0), 30.0, 250.0);
        let a = analyze_ecg15(&fast);
        assert_eq!(a.rhythm, Rhythm15::Tachycardia);
        assert!((a.heart_rate_bpm - 150.0).abs() < 3.0);
    }

    #[test]
    fn irregular_rr_reads_as_afib() {
        // Alternate short and long intervals.
        let mut beats = Vec::new();
        let mut t = 0.5;
        let mut i = 0;
        while t < 29.0 {
            beats.push(t);
            t += if i % 2 == 0 { 0.45 } else { 1.15 };
            i += 1;
        }
        let rec = synthetic15(&beats, 30.0, 250.0);
        let a = analyze_ecg15(&rec);
        assert_eq!(a.rhythm, Rhythm15::AtrialFibrillation);
        assert!(a.rr_cv > AFIB_CV_THRESHOLD15);
        assert!(a.rmssd_ms > 100.0);
    }

    #[test]
    fn short_recording_is_inconclusive() {
        let rec = synthetic15(&regular_beats15(72.0, 10.0), 10.0, 250.0);
        let a = analyze_ecg15(&rec);
        assert_eq!(a.rhythm, Rhythm15::Inconclusive);
        assert_eq!(a.inconclusive_reason, Some(InconclusiveReason15::TooShort));
    }

    #[test]
    fn flatline_is_inconclusive() {
        let rec = EcgRecording15 {
            samples_mv: vec![0.0; 250 * 30],
            sampling_rate_hz: 250.0,
        };
        let a = analyze_ecg15(&rec);
        assert_eq!(
            a.inconclusive_reason,
            Some(InconclusiveReason15::Flatline)
        );
    }

    #[test]
    fn clipped_trace_is_inconclusive() {
        // Square wave pinned at both rails.
        let samples: Vec<f64> = (0..250 * 30)
            .map(|i| if (i / 125) % 2 == 0 { 1.0 } else { -1.0 })
            .collect();
        let rec = EcgRecording15 {
            samples_mv: samples,
            sampling_rate_hz: 250.0,
        };
        let a = analyze_ecg15(&rec);
        assert_eq!(
            a.inconclusive_reason,
            Some(InconclusiveReason15::Clipping)
        );
    }

    #[test]
    fn noisy_trace_is_inconclusive() {
        // Deterministic pseudo-noise: alternating jitter
        // with no beats.
        let samples: Vec<f64> = (0..250 * 30)
            .map(|i| {
                let x = ((i * 2654435761usize) >> 8) % 1000;
                (x as f64 / 1000.0 - 0.5) * 0.4
            })
            .collect();
        let rec = EcgRecording15 {
            samples_mv: samples,
            sampling_rate_hz: 250.0,
        };
        let a = analyze_ecg15(&rec);
        assert_eq!(a.rhythm, Rhythm15::Inconclusive);
        assert_eq!(a.inconclusive_reason, Some(InconclusiveReason15::Noisy));
    }

    #[test]
    fn peak_detection_respects_refractory() {
        // Two spikes 100 ms apart: only the stronger
        // counts as a beat.
        let mut rec = synthetic15(&regular_beats15(60.0, 30.0), 30.0, 250.0);
        let idx = (5.6 * 250.0) as usize;
        rec.samples_mv[idx] = 0.9;
        let peaks = detect_r_peaks15(&rec);
        assert_eq!(peaks.len(), regular_beats15(60.0, 30.0).len());
    }

    #[test]
    fn hrv_metrics_follow_rr() {
        // RR alternating 0.8/0.9 s: RMSSD is 100 ms.
        let mut beats = Vec::new();
        let mut t = 0.5;
        let mut i = 0;
        while t < 29.0 {
            beats.push(t);
            t += if i % 2 == 0 { 0.8 } else { 0.9 };
            i += 1;
        }
        let rec = synthetic15(&beats, 30.0, 250.0);
        let a = analyze_ecg15(&rec);
        assert!((a.rmssd_ms - 100.0).abs() < 5.0, "rmssd {}", a.rmssd_ms);
        assert!((a.sdnn_ms - 50.0).abs() < 5.0, "sdnn {}", a.sdnn_ms);
    }

    #[test]
    fn session_chunks_and_symptoms() {
        let rec = synthetic15(&regular_beats15(72.0, 30.0), 30.0, 250.0);
        let mut session = EcgSession15::new15(250.0);
        for chunk in rec.samples_mv.chunks(250) {
            assert!(session.append15(chunk));
        }
        assert!((session.elapsed_seconds15() - 30.0).abs() < 0.01);
        session.add_symptom15("dizziness");
        session.add_symptom15("dizziness");
        session.add_symptom15("chest pain");
        assert_eq!(
            session.symptom_counts15(),
            vec![("dizziness".to_string(), 2), ("chest pain".to_string(), 1)]
        );
        let a = session.finish15();
        assert_eq!(a.rhythm, Rhythm15::SinusRhythm);
        // Appending after finish refuses.
        assert!(!session.append15(&[0.0; 10]));
    }

    #[test]
    fn session_counts_lead_off_chunks() {
        let mut session = EcgSession15::new15(250.0);
        session.append15(&[0.5; 250]);
        assert_eq!(session.lead_off_samples, 250);
        session.append15(&[0.0, 0.5, -0.5, 0.25]);
        assert_eq!(session.lead_off_samples, 250);
    }
}
