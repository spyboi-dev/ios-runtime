//! Audio device-clock probe (research round 27, iDroid
//! 5d6d429 #407 oracle; semantics only, our own code).
//!
//! CoreAudio's `GetZeroTimeStamp` must answer the
//! period boundary at or before now. An implementation
//! that advances at most one period per call lags for
//! as many calls as a stall lasted, and IO scheduled
//! against it runs late. The device clock here computes
//! the period from its anchor directly:
//! `period = floor(elapsed / period_duration)`, so
//! 10.5 periods after the anchor the first call answers
//! period 10 (advance-one-per-call answered period 1).
//!
//! Assertions run on a fake host clock (no sleeping):
//! first-call period after 10.5 periods, one-call stall
//! recovery, monotonic queries, exact period boundaries
//! with anchor-math host times, sample/host pair
//! consistency, freeze/resume across stop/start, and
//! the bridge wiring that anchors the output channel
//! clock to the session 24 MHz mach counter.

use std::cell::Cell;
use std::rc::Rc;

use android_bridge::audio_out::{AudioChannel, HOST_TICKS_PER_SECOND, OUTPUT_PERIOD_FRAMES};
use android_bridge::guest_libsystem::MachClock;
use avfoundation::audio_output::{AudioOutputBridge, DeviceClock, FnHostClock, WavFileSink};
use avfoundation::AVAudioEngine;

/// 48 kHz, 480-frame periods (10 ms), 24 MHz host
/// ticks: one period is exactly 240,000 ticks.
const RATE: u32 = 48000;
const PERIOD_FRAMES: u32 = 480;
const TPS: u64 = 24_000_000;
const PERIOD_TICKS: u64 = 240_000;
const ANCHOR_HOST: u64 = 1_000_000;

fn clock_48k() -> DeviceClock {
    DeviceClock::new(RATE, PERIOD_FRAMES, TPS, 0.0, ANCHOR_HOST).unwrap()
}

#[test]
fn first_call_after_10_5_periods_answers_period_10() {
    let clock = clock_48k();
    let host = ANCHOR_HOST + 10 * PERIOD_TICKS + PERIOD_TICKS / 2;
    let zero = clock.zero_timestamp(host);
    eprintln!(
        "10.5 periods: period {} sample {} host {}",
        zero.period_index, zero.sample_time, zero.host_time
    );
    assert_eq!(
        zero.period_index, 10,
        "first call lands on period 10, not 1"
    );
    assert_eq!(zero.sample_time, 4800.0);
    assert_eq!(zero.host_time, ANCHOR_HOST + 10 * PERIOD_TICKS);
    // The current pair sits half a period past it.
    let current = clock.current_timestamp(host);
    assert_eq!(current.period_index, 10);
    assert_eq!(current.sample_time, 5040.0);
    assert_eq!(current.host_time, host);
}

#[test]
fn stall_of_n_periods_recovers_in_one_call() {
    let clock = clock_48k();
    assert_eq!(clock.zero_timestamp(ANCHOR_HOST).period_index, 0);
    // No queries for 5000 periods, then one call.
    let host = ANCHOR_HOST + 5000 * PERIOD_TICKS + 12345;
    let zero = clock.zero_timestamp(host);
    assert_eq!(zero.period_index, 5000);
    assert_eq!(zero.sample_time, 5000.0 * PERIOD_FRAMES as f64);
    // And the next call is already current, not still
    // catching up.
    let next = clock.zero_timestamp(host + PERIOD_TICKS);
    assert_eq!(next.period_index, 5001);
}

#[test]
fn repeated_calls_are_monotonic_non_decreasing() {
    let clock = clock_48k();
    let hosts = [
        ANCHOR_HOST,
        ANCHOR_HOST + 1,
        ANCHOR_HOST + PERIOD_TICKS - 1,
        ANCHOR_HOST + PERIOD_TICKS,
        ANCHOR_HOST + PERIOD_TICKS,
        ANCHOR_HOST + PERIOD_TICKS / 2, // backwards read
        ANCHOR_HOST + 40 * PERIOD_TICKS,
        ANCHOR_HOST + 39 * PERIOD_TICKS, // backwards read
        ANCHOR_HOST + 40 * PERIOD_TICKS,
        ANCHOR_HOST + 400 * PERIOD_TICKS,
    ];
    let mut last_zero = clock.zero_timestamp(ANCHOR_HOST);
    let mut last_current = clock.current_timestamp(ANCHOR_HOST);
    for host in hosts {
        let zero = clock.zero_timestamp(host);
        let current = clock.current_timestamp(host);
        assert!(
            zero.period_index >= last_zero.period_index,
            "period {zero:?} after {last_zero:?}"
        );
        assert!(zero.sample_time >= last_zero.sample_time);
        assert!(zero.host_time >= last_zero.host_time);
        assert!(current.sample_time >= last_current.sample_time);
        assert!(current.host_time >= last_current.host_time);
        assert!(current.period_index >= last_current.period_index);
        last_zero = zero;
        last_current = current;
    }
    assert_eq!(last_zero.period_index, 400);
}

#[test]
fn zero_timestamp_boundary_and_pair_consistency() {
    // 44.1 kHz / 512-frame periods: the period does not
    // divide the 24 MHz tick evenly, so this also checks
    // rounding. Sample time is an exact boundary, host
    // time is the anchor math, and the pair agrees to
    // under one frame.
    let clock = DeviceClock::new(44100, 512, TPS, 0.0, 0).unwrap();
    for host in [0u64, 1, 278_639, 2_925_709, 24_000_000, 987_654_321] {
        let zero = clock.zero_timestamp(host);
        assert_eq!(
            zero.sample_time % 512.0,
            0.0,
            "sample {} not a boundary",
            zero.sample_time
        );
        assert_eq!(zero.sample_time, zero.period_index as f64 * 512.0);
        let expected_host = (zero.period_index as u128 * 512 * TPS as u128 / 44100) as u64;
        assert_eq!(zero.host_time, expected_host, "host time is anchor math");
        assert!(zero.host_time <= host, "boundary at or before now");
        let from_host = zero.host_time as f64 * 44100.0 / TPS as f64;
        let diff = zero.sample_time - from_host;
        assert!(diff >= 0.0 && diff < 1.0, "pair diff {diff} frames");

        let current = clock.current_timestamp(host);
        let current_from_host = current.host_time as f64 * 44100.0 / TPS as f64;
        assert!(
            (current.sample_time - current_from_host).abs() < 1.0,
            "current pair: sample {} vs host-derived {current_from_host}",
            current.sample_time
        );
        assert_eq!(current.period_index, zero.period_index);
        // Sample -> host round trip through the anchor.
        let back = clock.host_time_for_sample_time(current.sample_time);
        assert!(
            back.abs_diff(current.host_time) <= 1,
            "round trip {back} vs {}",
            current.host_time
        );
    }
}

#[test]
fn output_bridge_clock_freezes_on_stop() {
    let ticks = Rc::new(Cell::new(ANCHOR_HOST));
    let read = Rc::clone(&ticks);
    let mut bridge = AudioOutputBridge::new_with_host_clock(
        RATE,
        1,
        WavFileSink::new(1),
        PERIOD_FRAMES,
        Box::new(FnHostClock::new(move || read.get(), TPS)),
    )
    .unwrap();
    bridge.create().unwrap();
    bridge.start().unwrap();
    ticks.set(ANCHOR_HOST + 10 * PERIOD_TICKS + PERIOD_TICKS / 2);
    assert_eq!(bridge.zero_timestamp().period_index, 10);
    assert_eq!(bridge.current_sample_time(), 5040.0);
    bridge.stop().unwrap();
    ticks.set(ANCHOR_HOST + 900 * PERIOD_TICKS);
    assert_eq!(
        bridge.current_sample_time(),
        5040.0,
        "stopped clock does not advance"
    );
    assert_eq!(bridge.zero_timestamp().period_index, 10);
}

#[test]
fn engine_clock_resumes_without_counting_stopped_time() {
    let ticks = Rc::new(Cell::new(ANCHOR_HOST));
    let read = Rc::clone(&ticks);
    let mut engine = AVAudioEngine::new();
    engine.set_host_clock(Rc::new(FnHostClock::new(move || read.get(), TPS)));
    engine.attach("AVAudioPlayerNode");
    engine.start().unwrap();
    // Engine output format is 44.1 kHz / 512 frames.
    let period_ticks = 512u64 * TPS / 44100;
    ticks.set(ANCHOR_HOST + 10 * period_ticks + period_ticks / 2);
    assert_eq!(engine.zero_timestamp().period_index, 10);
    assert_eq!(engine.zero_timestamp().sample_time, 5120.0);
    let frozen = engine.current_sample_time();
    engine.stop();
    ticks.set(ANCHOR_HOST + 500 * period_ticks);
    assert_eq!(engine.current_sample_time(), frozen);
    engine.start().unwrap();
    ticks.set(ANCHOR_HOST + 501 * period_ticks);
    let resumed = engine.current_sample_time();
    assert!(
        (resumed - (frozen + 512.0)).abs() < 1.0,
        "resumed {resumed}, frozen {frozen}: stopped span must add no samples"
    );
}

#[test]
fn output_channel_clock_anchors_to_mach_ticks() {
    assert_eq!(HOST_TICKS_PER_SECOND, 24_000_000);
    assert_eq!(OUTPUT_PERIOD_FRAMES, 512);
    let mach = MachClock::new();
    let mut channel = AudioChannel::new();
    assert!(!channel.clock_anchored());
    let t0 = mach.ticks();
    channel.anchor_clock(t0);
    assert!(channel.clock_anchored());
    assert_eq!(channel.device_clock().anchor_host_time(), t0);
    assert_eq!(channel.device_clock().anchor_sample_time(), 0.0);
    // 250 ms of virtual mach time: 21.5 periods of
    // 512 frames at 44.1 kHz. The first query after the
    // advance lands on the current period in one call.
    mach.advance_virtual_ns(250_000_000);
    let t1 = mach.ticks();
    let expected_period = ((t1 - t0) as u128 * 44100 / (512 * TPS as u128)) as u64;
    assert!(
        expected_period >= 21,
        "250 ms is 21+ periods, got {expected_period}"
    );
    let zero = channel.zero_timestamp(t1);
    eprintln!(
        "mach-anchored channel: period {} sample {} host {} (anchor {t0})",
        zero.period_index, zero.sample_time, zero.host_time
    );
    assert_eq!(zero.period_index, expected_period);
    assert_eq!(zero.sample_time, expected_period as f64 * 512.0);
    let expected_host = t0 + (expected_period as u128 * 512 * TPS as u128 / 44100) as u64;
    assert_eq!(zero.host_time, expected_host);
    // Re-anchoring is a no-op once anchored (device
    // start happens once); reset clears it.
    channel.anchor_clock(t1 + 1_000_000);
    assert_eq!(channel.device_clock().anchor_host_time(), t0);
    channel.reset();
    assert!(!channel.clock_anchored());
}
