//! Mach clock 24 MHz probe (research round 28, iDroid
//! #447 oracle; semantics only, our own code).
//!
//! Every iPhone counter runs at 24 MHz, and Apple's audio
//! libraries convert `mach_absolute_time` with a
//! hardcoded 1/24000000 constant instead of asking
//! `mach_timebase_info`. The guest counter must therefore
//! tick at 24 MHz with timebase numer 125 / denom 3, or
//! the two conversion styles disagree by 41.67x.
//!
//! Assertions are guest-visible values through the same
//! `MachClock` the libSystem bridge handlers, the
//! QuartzCore media-time bridge, and the frame pacer
//! read: timebase is 125/3; two tick reads around a
//! known virtual-clock advance differ by the expected
//! 24 MHz ticks; converting ticks via the hardcoded
//! 1/24000000 constant and via the timebase yields the
//! same seconds; media time and monotonic time agree;
//! ticks are monotonic across many calls.

use android_bridge::guest_libsystem::{
    mach_ns_from_ticks, mach_ticks_from_ns, MachClock, MACH_TICKS_PER_SECOND,
    MACH_TIMEBASE_DENOM, MACH_TIMEBASE_NUMER,
};

/// One tick in nanoseconds through the timebase.
fn tick_ns() -> f64 {
    MACH_TIMEBASE_NUMER as f64 / MACH_TIMEBASE_DENOM as f64
}

/// Seconds from a tick delta the way guest code with the
/// hardcoded iPhone constant computes it.
fn seconds_hardcoded(ticks: u64) -> f64 {
    ticks as f64 / 24_000_000.0
}

/// Seconds from a tick delta the way guest code asking
/// `mach_timebase_info` computes it.
fn seconds_timebase(ticks: u64) -> f64 {
    ticks as f64 * tick_ns() / 1_000_000_000.0
}

#[test]
fn timebase_reports_24mhz() {
    let clock = MachClock::new();
    let (numer, denom) = clock.timebase();
    assert_eq!((numer, denom), (125, 3), "timebase is 125/3");
    assert_eq!(MACH_TICKS_PER_SECOND, 24_000_000);
    // 125/3 ns per tick at 24 MHz is exactly one second.
    assert_eq!(mach_ns_from_ticks(MACH_TICKS_PER_SECOND), 1_000_000_000);
    assert_eq!(mach_ticks_from_ns(1_000_000_000), MACH_TICKS_PER_SECOND);
    let tick = tick_ns();
    eprintln!("timebase {numer}/{denom}, tick {tick:.4} ns");
}

#[test]
fn virtual_advance_moves_ticks_at_24mhz() {
    let clock = MachClock::new();
    // Known virtual-clock advance: 250 ms.
    let before = clock.ticks();
    clock.advance_virtual_ns(250_000_000);
    let after = clock.ticks();
    let delta = after - before;
    let expected: u64 = 6_000_000; // 0.25 s * 24 MHz
    // Real elapsed between the two reads only adds ticks;
    // allow 10 ms of scheduling slack on top.
    assert!(delta >= expected, "delta {delta} below {expected}");
    assert!(
        delta <= expected + 240_000,
        "delta {delta} above {}",
        expected + 240_000
    );
    eprintln!("250 ms advance: {delta} ticks (expected {expected})");

    // Both guest conversion styles agree on the delta.
    let hard = seconds_hardcoded(delta);
    let base = seconds_timebase(delta);
    assert!(
        (hard - base).abs() < 1e-9,
        "hardcoded {hard} vs timebase {base}"
    );
    assert!(hard > 0.25 && hard < 0.26, "delta seconds {hard}");
}

#[test]
fn conversions_agree_across_scales() {
    // The 41.67x misconversion the slice fixes: at the old
    // 1/1 timebase, 24,000,000 ticks read as 0.024 s via
    // the timebase and 1 s via the constant. Both styles
    // must now land on the same second at every scale.
    for ticks in [1u64, 24, 24_000, 24_000_000, 864_000_000, 2_073_600_000_000] {
        let hard = seconds_hardcoded(ticks);
        let base = seconds_timebase(ticks);
        let rel = (hard - base).abs() / hard.max(1e-12);
        assert!(rel < 1e-12, "ticks {ticks}: hardcoded {hard} timebase {base}");
        // And the nanosecond round trip stays within one
        // tick of the tick count it came from.
        let back = mach_ticks_from_ns(mach_ns_from_ticks(ticks));
        assert!(
            ticks.abs_diff(back) <= 1,
            "ticks {ticks} round trip {back}"
        );
    }
}

#[test]
fn media_and_monotonic_clocks_agree() {
    let clock = MachClock::new();
    clock.advance_virtual_ns(1_500_000_000);
    let media = clock.media_time_secs();
    let (sec, nsec) = clock.monotonic_timespec();
    let mono = sec as f64 + nsec as f64 / 1_000_000_000.0;
    // Same elapsed source: CACurrentMediaTime (tick
    // derived) and CLOCK_MONOTONIC agree to one tick plus
    // the gap between the two calls.
    assert!(
        (media - mono).abs() < 0.01,
        "media {media} monotonic {mono}"
    );
    // Tick truncation can land media exactly on 1.5.
    assert!(media >= 1.5, "media {media}");
    // Media time also matches the tick conversion a guest
    // would compute from mach_absolute_time.
    let ticks = clock.ticks();
    let from_ticks = seconds_timebase(ticks);
    assert!(
        (from_ticks - media).abs() < 0.01,
        "ticks {ticks} -> {from_ticks} vs media {media}"
    );
    eprintln!("media {media:.6} mono {mono:.6} ticks {ticks}");
}

#[test]
fn ticks_are_monotonic_across_many_calls() {
    let clock = MachClock::new();
    let mut last = clock.ticks();
    for i in 0..100_000u32 {
        if i % 10_000 == 0 {
            clock.advance_virtual_ns(1_000_000);
        }
        let now = clock.ticks();
        assert!(now >= last, "ticks went backwards {last} -> {now}");
        last = now;
    }
    // Ten 1 ms advances: at least 240,000 ticks of
    // virtual advance are visible.
    assert!(last >= 240_000, "final ticks {last}");
    eprintln!("monotonic over 100k calls, final ticks {last}");
}
