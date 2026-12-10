//! Audio clock-drift probe: the guest tick clock and the
//! AudioTrack DAC clock differ, and the output ring must not
//! absorb that difference until it underruns or drops.
//!
//! Discipline (OneiOS #226): drift is applied once. The DAC
//! side of this simulation pulls at exactly the nominal rate
//! and is never trimmed; the guest side produces frames at
//! nominal * (1 + drift/1e6). Applying drift to both sides
//! would exercise ~4000 ppm against assertions written for
//! 2000 ppm.
//!
//! Each run prefills the ring to its half-full target
//! (44,100 frames), then runs 60 Hz ticks for 12 simulated
//! minutes: the guest emits a fractional-accumulated span per
//! tick, the DAC pulls 735 frames per tick. Untrimmed, a
//! 2000 ppm mismatch moves the fill by 88.2 frames/s and
//! reaches a ring edge from half-full in ~8.3 minutes, so
//! 12 minutes separates trimmed from untrimmed behavior.
//!
//! Asserted per run: no underrun, no overflow drop, post-pull
//! fill stays within target ±4,410 frames (±0.1 s), final
//! trim and drift estimate land within ±250 ppm of the true
//! drift, and slip matches the ppm integral: exactly, by
//! frame conservation (slip = guest excess - fill change,
//! ±8 frames of resample phase quantization), and against
//! drift * demand within the fill bound (±4,418 frames).

use android_bridge::audio_out::{AudioChannel, AudioSpan, TARGET_FILL_FRAMES};

const TICK_FRAMES: usize = 735; // 44100 / 60
const TICKS_12_MIN: usize = 60 * 60 * 12;
const TICKS_2_MIN: usize = 60 * 60 * 2;
const FILL_BOUND: i64 = 4_410;

fn pattern(frame: u64) -> i16 {
    ((frame.wrapping_mul(37) % 4000) as i16) - 2000
}

struct SimResult {
    underrun: u64,
    dropped: u64,
    min_fill: i64,
    max_fill: i64,
    final_fill: i64,
    trim_ppm: f64,
    drift_estimate_ppm: f64,
    slip_frames: f64,
    total_in: u64,
    total_demand: u64,
}

fn simulate(drift_ppm: f64, ticks: usize, check_output: bool) -> SimResult {
    let mut ch = AudioChannel::new();
    // Prefill to the half-full target with pattern frames
    // 0..TARGET_FILL_FRAMES (mono 44.1 kHz: step 1.0, so
    // output frames equal input frames duplicated to stereo).
    let prefill: Vec<i16> = (0..TARGET_FILL_FRAMES as u64).map(pattern).collect();
    ch.mix_tick(&[AudioSpan {
        player: 1,
        samples: prefill,
        channels: 1,
        rate: 44100,
    }]);
    assert_eq!(ch.stats().buffered_frames, TARGET_FILL_FRAMES as u64);

    let mut guest_frame = TARGET_FILL_FRAMES as u64;
    let mut guest_acc = 0.0f64;
    let mut total_in = TARGET_FILL_FRAMES as u64;
    let mut total_demand = 0u64;
    let mut pulled_frame = 0u64;
    let mut min_fill = TARGET_FILL_FRAMES as i64;
    let mut max_fill = TARGET_FILL_FRAMES as i64;
    let mut out = vec![0i16; TICK_FRAMES * 2];

    for _ in 0..ticks {
        // Guest side only: produce nominal * (1 + drift).
        guest_acc += TICK_FRAMES as f64 * (1.0 + drift_ppm / 1.0e6);
        let n = guest_acc.floor() as usize;
        guest_acc -= n as f64;
        let samples: Vec<i16> = (0..n as u64).map(|i| pattern(guest_frame + i)).collect();
        guest_frame += n as u64;
        total_in += n as u64;
        ch.mix_tick(&[AudioSpan {
            player: 1,
            samples,
            channels: 1,
            rate: 44100,
        }]);
        // DAC side: nominal rate, never trimmed.
        ch.pull(&mut out);
        total_demand += TICK_FRAMES as u64;
        if check_output {
            for i in 0..TICK_FRAMES {
                let expected = pattern(pulled_frame + i as u64);
                assert_eq!(
                    out[i * 2],
                    expected,
                    "left channel frame {}",
                    pulled_frame + i as u64
                );
                assert_eq!(
                    out[i * 2 + 1],
                    expected,
                    "right channel frame {}",
                    pulled_frame + i as u64
                );
            }
        }
        pulled_frame += TICK_FRAMES as u64;
        let fill = ch.stats().buffered_frames as i64;
        min_fill = min_fill.min(fill);
        max_fill = max_fill.max(fill);
    }

    let stats = ch.stats();
    SimResult {
        underrun: stats.underrun_frames,
        dropped: stats.dropped_frames,
        min_fill,
        max_fill,
        final_fill: stats.buffered_frames as i64,
        trim_ppm: stats.trim_ppm,
        drift_estimate_ppm: stats.drift_estimate_ppm,
        slip_frames: stats.slip_frames,
        total_in,
        total_demand,
    }
}

fn assert_drift_run(drift_ppm: f64) {
    let r = simulate(drift_ppm, TICKS_12_MIN, false);
    assert_eq!(r.underrun, 0, "underrun at {drift_ppm} ppm");
    assert_eq!(r.dropped, 0, "overflow drop at {drift_ppm} ppm");
    let target = TARGET_FILL_FRAMES as i64;
    assert!(
        r.min_fill >= target - FILL_BOUND && r.max_fill <= target + FILL_BOUND,
        "fill [{}, {}] outside target {target} ±{FILL_BOUND} at {drift_ppm} ppm",
        r.min_fill,
        r.max_fill
    );
    assert!(
        (r.trim_ppm - drift_ppm).abs() <= 250.0,
        "final trim {} ppm vs true drift {drift_ppm} ppm",
        r.trim_ppm
    );
    assert!(
        (r.drift_estimate_ppm - drift_ppm).abs() <= 250.0,
        "drift estimate {} ppm vs true drift {drift_ppm} ppm",
        r.drift_estimate_ppm
    );
    // Frame conservation: slip = guest excess - fill change
    // (drops and underruns are zero, asserted above). The
    // ±8 frame tolerance covers resample phase quantization
    // at span boundaries.
    let excess = r.total_in as f64 - TARGET_FILL_FRAMES as f64 - r.total_demand as f64;
    let fill_change = (r.final_fill - target) as f64;
    let conservation_slip = excess - fill_change;
    assert!(
        (r.slip_frames - conservation_slip).abs() <= 8.0,
        "slip {} vs conservation {conservation_slip} at {drift_ppm} ppm",
        r.slip_frames
    );
    // Slip against the ppm integral over DAC demand: the
    // difference is exactly the fill change, bounded by the
    // fill bound plus phase quantization.
    let integral = drift_ppm / 1.0e6 * r.total_demand as f64;
    assert!(
        (r.slip_frames - integral).abs() <= FILL_BOUND as f64 + 8.0,
        "slip {} vs ppm integral {integral} at {drift_ppm} ppm",
        r.slip_frames
    );
}

#[test]
fn fast_guest_plus_2000ppm_stays_bounded_for_12_minutes() {
    assert_drift_run(2000.0);
}

#[test]
fn slow_guest_minus_2000ppm_stays_bounded_for_12_minutes() {
    assert_drift_run(-2000.0);
}

#[test]
fn zero_drift_applies_no_trim_and_output_is_byte_identical() {
    let r = simulate(0.0, TICKS_2_MIN, true);
    assert_eq!(r.underrun, 0);
    assert_eq!(r.dropped, 0);
    assert_eq!(r.trim_ppm, 0.0, "trim must stay exactly zero");
    assert_eq!(r.drift_estimate_ppm, 0.0);
    assert_eq!(r.slip_frames, 0.0, "no slip at zero drift");
    assert_eq!(r.min_fill, TARGET_FILL_FRAMES as i64);
    assert_eq!(r.max_fill, TARGET_FILL_FRAMES as i64);
    // Output equality with the input pattern (duplicated to
    // stereo) was asserted per frame inside simulate().
}
