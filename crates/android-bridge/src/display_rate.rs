//! Display-rate pacing policy: which refresh rate the
//! guest is paced at, and which rate the panel is asked
//! for, given what the display advertises and what the
//! system currently allows.
//!
//! Semantics from iDroid 18d73ad (#352), oracle only
//! (GPL-3.0; this is own code): pacing the guest at the
//! fastest advertised mode renders frames the panel
//! cannot show evenly when the system allows less (a
//! 165 Hz mode under a 120 Hz allowance). The rate is
//! capped at the system's peak refresh allowance
//! (`peak_refresh_rate`; 60 Hz under battery saver) and
//! the highest advertised mode at the current resolution
//! at or under the cap wins. The currently active mode
//! is not the cap: a panel idling at 60 Hz must not lock
//! the guest there. Battery-saver toggles move the panel
//! rate request live, while the guest beat itself is
//! fixed at boot. The requested rate resets per boot, so
//! a second guest does not inherit the first guest's
//! rate; within a boot it never drops below the rate
//! the guest reported.
//!
//! This module is policy only. Frame timing stays with
//! `frame_pacer::FramePacer` (commit-triggered vsync,
//! coalescing, grid ticks): the boot-fixed beat converts
//! to a period and is handed to the pacer through
//! `apply_beat_to_pacer`. The drawable pool
//! (metal-compat round 16) likewise keeps taking its
//! refresh rate as given; this policy is what decides
//! the number it should be given. Launcher wiring
//! (reading the mode list / peak allowance / saver state
//! from Android and applying the panel request) is owed;
//! every mutator returns the full decision so the
//! launcher can apply it without re-deriving anything.
//!
//! Precedence, highest first:
//!
//! 1. Battery saver is a hard cap: the panel request
//!    drops to the highest mode at or under 60 Hz even
//!    when the guest floor is higher. The guest beat
//!    does not move; surplus guest frames coalesce in
//!    the pacer. Turning saver off restores the request.
//! 2. The guest floor: the highest rate the guest has
//!    reported this boot, clamped to the peak allowance
//!    in force when it was reported (a guest reporting
//!    165 Hz under a 120 Hz allowance floors at 120 Hz,
//!    never above the allowance). Later drops — a lower
//!    re-report, a lowered peak allowance, an idle
//!    active mode — do not pull the request under the
//!    floor within the boot.
//! 3. Mode selection under the peak allowance: highest
//!    mode at the current resolution at or under the
//!    allowance. Modes at other resolutions never win,
//!    and the active mode's rate is ignored.
//!
//! Rates are millihertz so fractional panel rates
//! (119.88 Hz and kin) compare exactly.

use crate::frame_pacer::FramePacer;

/// Battery-saver cap.
pub const BATTERY_SAVER_CAP_MILLIHZ: u32 = 60_000;

/// One advertised display mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DisplayMode {
    pub id: u32,
    pub width: u32,
    pub height: u32,
    pub refresh_millihz: u32,
}

impl DisplayMode {
    pub fn new(id: u32, width: u32, height: u32, refresh_millihz: u32) -> Self {
        Self {
            id,
            width,
            height,
            refresh_millihz,
        }
    }

    /// Whole-hertz convenience constructor.
    pub fn hz(id: u32, width: u32, height: u32, refresh_hz: u32) -> Self {
        Self::new(id, width, height, refresh_hz * 1_000)
    }
}

/// What the display and system report at a point in
/// time. `active_refresh_millihz` is carried for
/// diagnostics only; selection deliberately ignores it
/// so an idle panel cannot lock the guest to its idle
/// rate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DisplayFacts {
    pub modes: Vec<DisplayMode>,
    pub current_width: u32,
    pub current_height: u32,
    pub active_refresh_millihz: u32,
    /// System peak refresh allowance
    /// (`peak_refresh_rate`); `None` means no allowance
    /// cap beyond the advertised modes.
    pub peak_refresh_millihz: Option<u32>,
}

/// The full rate decision after any state change: what
/// to ask the panel for, and the boot-fixed guest beat.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RateDecision {
    /// Mode to request, when a mode at the current
    /// resolution exists.
    pub panel_mode: Option<DisplayMode>,
    /// Rate to request from the panel, millihertz.
    pub panel_request_millihz: u32,
    /// Guest pacing beat, fixed at boot, millihertz.
    pub guest_beat_millihz: u32,
    /// Within-boot floor from the guest's reported rate.
    pub guest_floor_millihz: u32,
    /// Cap in force for this decision (peak allowance,
    /// or the saver cap while saver is on).
    pub effective_cap_millihz: u32,
    pub battery_saver: bool,
}

/// Highest mode at `width`x`height` at or under
/// `cap_millihz`. When every mode at the resolution is
/// above the cap the panel cannot go lower at that
/// resolution, so the lowest such mode wins. Ties on
/// rate break to the lowest mode id. `None` when no
/// mode matches the resolution.
pub fn select_mode(
    modes: &[DisplayMode],
    width: u32,
    height: u32,
    cap_millihz: u32,
) -> Option<DisplayMode> {
    let at_resolution = modes
        .iter()
        .copied()
        .filter(|m| m.width == width && m.height == height && m.refresh_millihz > 0);
    let under_cap = at_resolution
        .clone()
        .filter(|m| m.refresh_millihz <= cap_millihz)
        .max_by(|a, b| {
            a.refresh_millihz
                .cmp(&b.refresh_millihz)
                .then(b.id.cmp(&a.id))
        });
    under_cap.or_else(|| {
        at_resolution.min_by(|a, b| {
            a.refresh_millihz
                .cmp(&b.refresh_millihz)
                .then(a.id.cmp(&b.id))
        })
    })
}

/// Per-boot display-rate state machine. Construct with
/// `boot` for each guest boot; a fresh `boot` on the
/// same value resets every per-boot field, so nothing
/// (floor, beat, request) carries into the next guest.
#[derive(Clone, Debug)]
pub struct DisplayRatePacing {
    facts: DisplayFacts,
    battery_saver: bool,
    guest_floor_millihz: u32,
    guest_beat_millihz: u32,
    decision: RateDecision,
}

impl DisplayRatePacing {
    /// Start a boot: reset all per-boot state, record
    /// the guest's reported rate as the floor (clamped
    /// to the peak allowance), select under the cap in
    /// force, and fix the guest beat at the resulting
    /// request for the whole boot.
    pub fn boot(
        facts: DisplayFacts,
        battery_saver: bool,
        guest_reported_millihz: u32,
    ) -> Self {
        let mut pacing = Self {
            facts,
            battery_saver,
            guest_floor_millihz: 0,
            guest_beat_millihz: 0,
            decision: RateDecision {
                panel_mode: None,
                panel_request_millihz: 0,
                guest_beat_millihz: 0,
                guest_floor_millihz: 0,
                effective_cap_millihz: 0,
                battery_saver,
            },
        };
        pacing.record_guest_report(guest_reported_millihz);
        pacing.decision = pacing.decide();
        pacing.guest_beat_millihz = pacing.decision.panel_request_millihz;
        pacing.decision.guest_beat_millihz = pacing.guest_beat_millihz;
        pacing
    }

    /// Reboot in place: identical to a fresh `boot`, so
    /// the previous guest's floor, beat, and request
    /// cannot leak into this one.
    pub fn reboot(
        &mut self,
        facts: DisplayFacts,
        battery_saver: bool,
        guest_reported_millihz: u32,
    ) -> RateDecision {
        *self = Self::boot(facts, battery_saver, guest_reported_millihz);
        self.decision
    }

    pub fn decision(&self) -> RateDecision {
        self.decision
    }

    /// Battery-saver toggle: moves the panel request
    /// live (down to the saver cap, back up on release).
    /// The guest beat stays at its boot value.
    pub fn set_battery_saver(&mut self, on: bool) -> RateDecision {
        self.battery_saver = on;
        self.decision = self.decide();
        self.decision
    }

    /// Peak allowance change. Raising it can raise the
    /// request; lowering it does not pull the request
    /// under the guest floor within the boot.
    pub fn set_peak_refresh_millihz(&mut self, peak: Option<u32>) -> RateDecision {
        self.facts.peak_refresh_millihz = peak;
        self.decision = self.decide();
        self.decision
    }

    /// Guest re-report of its rate. A higher report
    /// raises the floor (clamped to the peak allowance
    /// in force); a lower one never lowers it. The beat
    /// stays boot-fixed either way.
    pub fn report_guest_rate(&mut self, reported_millihz: u32) -> RateDecision {
        self.record_guest_report(reported_millihz);
        self.decision = self.decide();
        self.decision
    }

    /// Active-mode change (the panel idling down, or
    /// waking). Recorded for diagnostics; selection
    /// ignores it, so the decision cannot move.
    pub fn set_active_refresh_millihz(&mut self, active_millihz: u32) -> RateDecision {
        self.facts.active_refresh_millihz = active_millihz;
        self.decision = self.decide();
        self.decision
    }

    /// Mode list / resolution change (display re-plug,
    /// resolution switch). Selection re-runs at the new
    /// facts; floor and beat carry within the boot.
    pub fn update_display(&mut self, facts: DisplayFacts) -> RateDecision {
        self.facts = facts;
        self.decision = self.decide();
        self.decision
    }

    /// Hand the boot-fixed beat to the frame pacer as
    /// its grid period. This is the whole composition
    /// with commit-vsync / vblank grid ticks: the pacer
    /// keeps owning when frames fire; this policy only
    /// decides the rate its grid runs at.
    pub fn apply_beat_to_pacer(&self, pacer: &mut FramePacer) {
        if self.guest_beat_millihz > 0 {
            pacer.set_period_ns(period_ns_for_millihz(self.guest_beat_millihz));
        }
    }

    fn record_guest_report(&mut self, reported_millihz: u32) {
        let allowance = self.facts.peak_refresh_millihz.unwrap_or(u32::MAX);
        let clamped = reported_millihz.min(allowance);
        self.guest_floor_millihz = self.guest_floor_millihz.max(clamped);
    }

    fn decide(&self) -> RateDecision {
        let peak = self.facts.peak_refresh_millihz.unwrap_or(u32::MAX);
        let effective_cap = if self.battery_saver {
            peak.min(BATTERY_SAVER_CAP_MILLIHZ)
        } else {
            peak
        };
        let selected = select_mode(
            &self.facts.modes,
            self.facts.current_width,
            self.facts.current_height,
            effective_cap,
        );
        // The floor raises the request within the boot,
        // except under battery saver, whose cap is hard.
        // Raising picks the lowest mode at the resolution
        // that reaches the floor; with no such mode the
        // floor itself is requested (a preferred rate
        // need not name an advertised mode).
        let (panel_mode, panel_request_millihz) = if self.battery_saver {
            match selected {
                Some(mode) => (Some(mode), mode.refresh_millihz),
                None => (None, effective_cap.min(BATTERY_SAVER_CAP_MILLIHZ)),
            }
        } else {
            let selected_rate = selected.map(|m| m.refresh_millihz).unwrap_or(0);
            if self.guest_floor_millihz > selected_rate {
                let floor_mode = self
                    .facts
                    .modes
                    .iter()
                    .copied()
                    .filter(|m| {
                        m.width == self.facts.current_width
                            && m.height == self.facts.current_height
                            && m.refresh_millihz >= self.guest_floor_millihz
                    })
                    .min_by(|a, b| {
                        a.refresh_millihz
                            .cmp(&b.refresh_millihz)
                            .then(a.id.cmp(&b.id))
                    });
                match floor_mode {
                    Some(mode) => (Some(mode), mode.refresh_millihz),
                    None => (selected, self.guest_floor_millihz),
                }
            } else {
                match selected {
                    Some(mode) => (Some(mode), mode.refresh_millihz),
                    None => (None, effective_cap.min(self.guest_floor_millihz.max(1))),
                }
            }
        };
        RateDecision {
            panel_mode,
            panel_request_millihz,
            guest_beat_millihz: self.guest_beat_millihz,
            guest_floor_millihz: self.guest_floor_millihz,
            effective_cap_millihz: effective_cap,
            battery_saver: self.battery_saver,
        }
    }
}

/// Grid period for a rate, rounded to the nearest
/// nanosecond (120 Hz -> 8,333,333 ns).
pub fn period_ns_for_millihz(millihz: u32) -> u64 {
    if millihz == 0 {
        return 0;
    }
    (1_000_000_000_000u64 + (millihz as u64) / 2) / millihz as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(peak: Option<u32>, active_hz: u32) -> DisplayFacts {
        DisplayFacts {
            modes: vec![
                DisplayMode::hz(1, 1080, 2400, 60),
                DisplayMode::hz(2, 1080, 2400, 90),
                DisplayMode::hz(3, 1080, 2400, 120),
                DisplayMode::hz(4, 1080, 2400, 165),
                // A faster mode at another resolution
                // must never win at the current one.
                DisplayMode::hz(5, 720, 1600, 240),
            ],
            current_width: 1080,
            current_height: 2400,
            active_refresh_millihz: active_hz * 1_000,
            peak_refresh_millihz: peak,
        }
    }

    #[test]
    fn fastest_mode_is_capped_at_peak_allowance() {
        let pacing = DisplayRatePacing::boot(facts(Some(120_000), 120), false, 165_000);
        let d = pacing.decision();
        assert_eq!(d.panel_request_millihz, 120_000);
        assert_eq!(d.panel_mode.map(|m| m.id), Some(3));
        assert_eq!(d.guest_beat_millihz, 120_000);
        // The 165 Hz report floors at the allowance.
        assert_eq!(d.guest_floor_millihz, 120_000);
    }

    #[test]
    fn saver_caps_live_and_restores_beat_unchanged() {
        let mut pacing = DisplayRatePacing::boot(facts(Some(120_000), 120), false, 120_000);
        let capped = pacing.set_battery_saver(true);
        assert_eq!(capped.panel_request_millihz, 60_000);
        assert_eq!(capped.panel_mode.map(|m| m.id), Some(1));
        assert_eq!(capped.guest_beat_millihz, 120_000);
        let restored = pacing.set_battery_saver(false);
        assert_eq!(restored.panel_request_millihz, 120_000);
        assert_eq!(restored.guest_beat_millihz, 120_000);
    }

    #[test]
    fn boot_under_saver_fixes_beat_at_saver_rate() {
        let mut pacing = DisplayRatePacing::boot(facts(Some(120_000), 60), true, 120_000);
        assert_eq!(pacing.decision().panel_request_millihz, 60_000);
        assert_eq!(pacing.decision().guest_beat_millihz, 60_000);
        let restored = pacing.set_battery_saver(false);
        assert_eq!(restored.panel_request_millihz, 120_000);
        assert_eq!(restored.guest_beat_millihz, 60_000);
    }

    #[test]
    fn idle_active_mode_does_not_lock_guest() {
        let mut pacing = DisplayRatePacing::boot(facts(Some(120_000), 60), false, 60_000);
        assert_eq!(pacing.decision().panel_request_millihz, 120_000);
        let after = pacing.set_active_refresh_millihz(60_000);
        assert_eq!(after.panel_request_millihz, 120_000);
        assert_eq!(after.guest_beat_millihz, 120_000);
    }

    #[test]
    fn reboot_resets_floor_beat_and_request() {
        let mut pacing = DisplayRatePacing::boot(facts(Some(120_000), 120), false, 120_000);
        assert_eq!(pacing.decision().guest_floor_millihz, 120_000);
        // Second guest under a 90 Hz allowance reporting
        // 60 Hz: no inheritance of the 120 Hz floor.
        let d = pacing.reboot(facts(Some(90_000), 60), false, 60_000);
        assert_eq!(d.panel_request_millihz, 90_000);
        assert_eq!(d.guest_beat_millihz, 90_000);
        assert_eq!(d.guest_floor_millihz, 60_000);
    }

    #[test]
    fn within_boot_floor_holds_against_drops() {
        let mut pacing = DisplayRatePacing::boot(facts(Some(120_000), 120), false, 120_000);
        // Lower re-report and lowered allowance: the
        // request stays at the reported rate.
        assert_eq!(
            pacing.report_guest_rate(60_000).panel_request_millihz,
            120_000
        );
        let d = pacing.set_peak_refresh_millihz(Some(90_000));
        assert_eq!(d.panel_request_millihz, 120_000);
        assert_eq!(d.panel_mode.map(|m| m.id), Some(3));
        // Battery saver still wins over the floor.
        assert_eq!(
            pacing.set_battery_saver(true).panel_request_millihz,
            60_000
        );
        assert_eq!(
            pacing.set_battery_saver(false).panel_request_millihz,
            120_000
        );
    }

    #[test]
    fn selection_edges() {
        let f = facts(None, 60);
        // No allowance: fastest at the resolution.
        assert_eq!(
            select_mode(&f.modes, 1080, 2400, u32::MAX).map(|m| m.refresh_millihz),
            Some(165_000)
        );
        // Cap under every mode: lowest at the resolution.
        assert_eq!(
            select_mode(&f.modes, 1080, 2400, 30_000).map(|m| m.refresh_millihz),
            Some(60_000)
        );
        // No mode at the resolution.
        assert_eq!(select_mode(&f.modes, 800, 600, u32::MAX), None);
        // Fractional rates compare exactly.
        let frac = vec![
            DisplayMode::new(1, 1080, 2400, 119_880),
            DisplayMode::hz(2, 1080, 2400, 120),
        ];
        assert_eq!(
            select_mode(&frac, 1080, 2400, 119_900).map(|m| m.id),
            Some(1)
        );
    }

    #[test]
    fn period_conversion() {
        assert_eq!(period_ns_for_millihz(120_000), 8_333_333);
        assert_eq!(period_ns_for_millihz(60_000), 16_666_667);
        assert_eq!(period_ns_for_millihz(0), 0);
    }
}
