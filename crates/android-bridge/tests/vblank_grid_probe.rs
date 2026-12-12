//! VBLANK grid-tick probe (reims-vgpu round 43 semantics,
//! docs/reference/reims-vgpu.md).
//!
//! The gate drives the hand-off itself on a synthetic
//! clock: `FramePacer::link_fire` decides each fire and
//! the host `CADisplayLink` consumes its tick advance
//! and stamp, the same pair `tick_display_links` wires
//! to the guest (the guest link takes the stamp; the
//! count lives in the pacer and this model). Grid math
//! and refresh arithmetic tested apart both pass with a
//! step of one; only the hand-off shows a late fire
//! understating the count.
//!
//! Gate assertions:
//! (a) on-time fires advance the count by 1 and stamp
//!     the grid tick;
//! (b) a fire asked 3.5 periods after the last stamp is
//!     one callback whose count moves by 3, stamped on
//!     the latest grid tick, and the period derived as
//!     stamp gap over count gap equals the mode period
//!     across the stall;
//! (c) a commit-vsync early fire between ticks stamps
//!     wall time, advances the count by 0, and does not
//!     change the next grid fire's advance;
//! (d) the count stands while no fire is asked for, and
//!     the next fire carries the ticks passed meanwhile;
//! (e) legacy mode keeps its pre-slice behavior: every
//!     ask fires, stamped at wall time.

use android_bridge::frame_pacer::{FramePacer, LinkFire, PacerMode, DEFAULT_PERIOD_NS};
use coreanimation::CADisplayLink;

const PERIOD: u64 = DEFAULT_PERIOD_NS;
const MS: u64 = 1_000_000;

/// One hand-off step: ask the pacer at `now_ns`, deliver
/// the fire to the display link if one is due.
fn hand_off(pacer: &mut FramePacer, link: &mut CADisplayLink, now_ns: u64) -> Option<LinkFire> {
    let fire = pacer.link_fire(now_ns)?;
    let delivered = link.advance_to(fire.tick_advance, fire.stamp_ns as f64 / 1e9);
    assert_eq!(delivered, Some(link.frames));
    Some(fire)
}

#[test]
fn vblank_grid_ticks_probe() {
    let mut pacer = FramePacer::new(PacerMode::CommitVsync, 0);
    let mut link = CADisplayLink::new("probe");

    // (a) On time: one tick per period, grid stamps.
    let fire = hand_off(&mut pacer, &mut link, PERIOD).expect("fire");
    assert_eq!(fire.tick_advance, 1);
    assert_eq!(fire.stamp_ns, PERIOD);
    assert!(fire.on_grid);
    let fire = hand_off(&mut pacer, &mut link, 2 * PERIOD).expect("fire");
    assert_eq!(fire.tick_advance, 1);
    assert_eq!(fire.stamp_ns, 2 * PERIOD);
    assert_eq!(link.frames, 2);
    assert_eq!(pacer.link_tick_count(), 2);
    let stamp_before_stall = fire.stamp_ns;
    let count_before_stall = pacer.link_tick_count();

    // (b) Asked 3.5 periods after the last stamp: one
    // callback, count +3, stamped on the grid tick at
    // 5 periods, not at the 5.5-period wall time.
    let asked = stamp_before_stall + 3 * PERIOD + PERIOD / 2;
    let fire = hand_off(&mut pacer, &mut link, asked).expect("fire");
    assert_eq!(fire.tick_advance, 3);
    assert_eq!(fire.stamp_ns, 5 * PERIOD);
    assert!(fire.on_grid);
    assert_eq!(link.frames, 5);
    assert_eq!(pacer.link_tick_count(), 5);
    assert!((link.timestamp - 5.0 * PERIOD as f64 / 1e9).abs() < 1e-9);
    // The guest's period derivation across the stall:
    // stamp gap over count gap is the mode period.
    let derived_period_ns =
        (fire.stamp_ns - stamp_before_stall) / (pacer.link_tick_count() - count_before_stall);
    assert_eq!(derived_period_ns, PERIOD);
    println!(
        "stall: asked {} ns, one fire advance {} stamp {} derived period {} ns",
        asked, fire.tick_advance, fire.stamp_ns, derived_period_ns
    );

    // On time again after the stall: back to +1.
    let fire = hand_off(&mut pacer, &mut link, 6 * PERIOD).expect("fire");
    assert_eq!(fire.tick_advance, 1);
    assert_eq!(fire.stamp_ns, 6 * PERIOD);

    // (c) Early fire between ticks (commit-vsync): wall
    // stamp, zero advance, frames stand; the next grid
    // fire still advances by the one tick passed.
    let early_at = 6 * PERIOD + 8 * MS;
    let fire = hand_off(&mut pacer, &mut link, early_at).expect("fire");
    assert_eq!(fire.tick_advance, 0);
    assert_eq!(fire.stamp_ns, early_at);
    assert!(!fire.on_grid);
    assert_eq!(link.frames, 6);
    assert_eq!(pacer.link_tick_count(), 6);
    let fire = hand_off(&mut pacer, &mut link, 7 * PERIOD).expect("fire");
    assert_eq!(fire.tick_advance, 1);
    assert_eq!(fire.stamp_ns, 7 * PERIOD);
    assert_eq!(link.frames, 7);

    // (d) No asks while the display sleeps: the count
    // stands, and the wake fire carries every tick
    // passed meanwhile (10 periods of sleep, asked half
    // a period after the last slept-through tick).
    assert_eq!(pacer.link_tick_count(), 7);
    let wake = 7 * PERIOD + 10 * PERIOD + PERIOD / 2;
    let fire = hand_off(&mut pacer, &mut link, wake).expect("fire");
    assert_eq!(fire.tick_advance, 10);
    assert_eq!(fire.stamp_ns, 17 * PERIOD);
    assert_eq!(link.frames, 17);
    assert_eq!(pacer.link_tick_count(), 17);
}

#[test]
fn vblank_legacy_mode_unchanged() {
    // (e) Legacy grid mode reproduces pre-slice link
    // behavior: every ask fires at wall time, spacing
    // gate included in neither direction.
    let mut pacer = FramePacer::new(PacerMode::LegacyGrid, 0);
    let mut link = CADisplayLink::new("probe");
    let fire = hand_off(&mut pacer, &mut link, 5 * MS).expect("fire");
    assert_eq!(fire.tick_advance, 1);
    assert_eq!(fire.stamp_ns, 5 * MS);
    assert!(!fire.on_grid);
    let fire = hand_off(&mut pacer, &mut link, 6 * MS).expect("fire");
    assert_eq!(fire.stamp_ns, 6 * MS);
    assert_eq!(link.frames, 2);
}
