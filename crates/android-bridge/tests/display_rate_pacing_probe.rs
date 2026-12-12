//! Display-rate pacing probe (iDroid 18d73ad #352
//! semantics, oracle only; own code in
//! `display_rate.rs`).
//!
//! Gate: a panel advertising 60/90/120/165 Hz at the
//! current resolution (plus 240 Hz at another
//! resolution) under a 120 Hz peak allowance.
//! (a) 165 Hz mode / 120 Hz cap picks 120 Hz;
//! (b) battery saver caps the panel request at 60 Hz
//!     live and restores 120 Hz, guest beat fixed;
//! (c) an idle 60 Hz active mode is ignored;
//! (d) reboot resets floor/beat/request (second guest
//!     inherits nothing);
//! (e) within a boot the request never drops below
//!     the guest's reported rate.
//! Composition: the boot beat drives the shipped
//! `FramePacer` grid period (commit-vsync / vblank
//! grid ticks keep owning fire timing).

use android_bridge::display_rate::{
    period_ns_for_millihz, DisplayFacts, DisplayMode, DisplayRatePacing,
};
use android_bridge::frame_pacer::{FramePacer, PacerMode};

fn facts(peak_millihz: Option<u32>, active_hz: u32) -> DisplayFacts {
    DisplayFacts {
        modes: vec![
            DisplayMode::hz(1, 1080, 2400, 60),
            DisplayMode::hz(2, 1080, 2400, 90),
            DisplayMode::hz(3, 1080, 2400, 120),
            DisplayMode::hz(4, 1080, 2400, 165),
            DisplayMode::hz(5, 720, 1600, 240),
        ],
        current_width: 1080,
        current_height: 2400,
        active_refresh_millihz: active_hz * 1_000,
        peak_refresh_millihz: peak_millihz,
    }
}

#[test]
fn display_rate_pacing_gate() {
    // (a) + (c): 165 advertised, 120 allowed, panel
    // idling at 60 active. Pick 120, beat 120.
    let mut pacing = DisplayRatePacing::boot(facts(Some(120_000), 60), false, 165_000);
    let boot = pacing.decision();
    println!(
        "boot: request={} mode={:?} beat={} floor={} cap={}",
        boot.panel_request_millihz,
        boot.panel_mode.map(|m| m.id),
        boot.guest_beat_millihz,
        boot.guest_floor_millihz,
        boot.effective_cap_millihz
    );
    assert_eq!(boot.panel_request_millihz, 120_000);
    assert_eq!(boot.panel_mode.map(|m| m.id), Some(3));
    assert_eq!(boot.guest_beat_millihz, 120_000);
    assert_eq!(boot.guest_floor_millihz, 120_000);

    // Composition: beat sets the pacer grid period.
    let mut pacer = FramePacer::new(PacerMode::CommitVsync, 0);
    pacing.apply_beat_to_pacer(&mut pacer);
    let period = pacer.next_grid_after(0);
    println!("pacer period_ns={period}");
    assert_eq!(period, 8_333_333);
    assert_eq!(period, period_ns_for_millihz(120_000));

    // (b) Saver caps live, restores, beat unmoved.
    let capped = pacing.set_battery_saver(true);
    println!(
        "saver on: request={} mode={:?} beat={}",
        capped.panel_request_millihz,
        capped.panel_mode.map(|m| m.id),
        capped.guest_beat_millihz
    );
    assert_eq!(capped.panel_request_millihz, 60_000);
    assert_eq!(capped.panel_mode.map(|m| m.id), Some(1));
    assert_eq!(capped.guest_beat_millihz, 120_000);
    let restored = pacing.set_battery_saver(false);
    println!("saver off: request={}", restored.panel_request_millihz);
    assert_eq!(restored.panel_request_millihz, 120_000);
    assert_eq!(restored.guest_beat_millihz, 120_000);

    // (c) Idle active mode moves nothing.
    let idle = pacing.set_active_refresh_millihz(60_000);
    println!("idle active 60: request={}", idle.panel_request_millihz);
    assert_eq!(idle.panel_request_millihz, 120_000);

    // (e) Within-boot floor: lower re-report and a
    // lowered peak allowance do not drop the request
    // below the guest's reported (clamped) 120 Hz.
    let rereport = pacing.report_guest_rate(60_000);
    assert_eq!(rereport.panel_request_millihz, 120_000);
    let lowered = pacing.set_peak_refresh_millihz(Some(90_000));
    println!(
        "peak lowered to 90: request={} floor={}",
        lowered.panel_request_millihz, lowered.guest_floor_millihz
    );
    assert_eq!(lowered.panel_request_millihz, 120_000);
    assert_eq!(lowered.guest_floor_millihz, 120_000);

    // (d) Reboot resets: second guest, 90 Hz allowance,
    // reports 60 Hz. No 120 Hz floor/beat inheritance.
    let second = pacing.reboot(facts(Some(90_000), 60), false, 60_000);
    println!(
        "reboot: request={} beat={} floor={}",
        second.panel_request_millihz, second.guest_beat_millihz, second.guest_floor_millihz
    );
    assert_eq!(second.panel_request_millihz, 90_000);
    assert_eq!(second.guest_beat_millihz, 90_000);
    assert_eq!(second.guest_floor_millihz, 60_000);
}
