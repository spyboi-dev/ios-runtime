//! Guest haptics: feedback-generator intents mapped onto the
//! Android device motor.
//!
//! Shape follows the round-30 oracle semantics (behavior only,
//! own code): a guest tap or vibration is detected as a
//! discrete intent and played through the host motor with a
//! fallback ladder — composition primitives when the motor
//! supports them, else a predefined effect the motor natively
//! supports, else a short amplitude-controlled pulse. Motors
//! with neither primitives nor amplitude control still get a
//! fixed-strength pulse whose duration carries the strength.
//!
//! This module is pure: intents in, vibration requests out,
//! keyed on a capability profile the launcher reports once.
//! The bridge drains the bounded intent queue and encodes
//! requests for the launcher's Vibrator path.

use std::collections::VecDeque;

/// Android `VibrationEffect.Composition` primitive ids.
pub mod primitive {
    pub const CLICK: u8 = 1;
    pub const THUD: u8 = 2;
    pub const SPIN: u8 = 3;
    pub const QUICK_RISE: u8 = 4;
    pub const SLOW_RISE: u8 = 5;
    pub const QUICK_FALL: u8 = 6;
    pub const TICK: u8 = 7;
    pub const LOW_TICK: u8 = 8;
}

/// Android predefined `VibrationEffect` ids.
pub mod effect {
    pub const CLICK: u8 = 0;
    pub const DOUBLE_CLICK: u8 = 1;
    pub const TICK: u8 = 2;
    pub const HEAVY_CLICK: u8 = 5;
}

/// What the device motor can do, reported by the launcher.
/// Masks carry one bit per id (`1 << id`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MotorCaps {
    pub has_vibrator: bool,
    pub primitive_mask: u32,
    pub effect_mask: u32,
    pub amplitude_control: bool,
    pub vendor: VendorCaps,
}

/// A vendor haptics interface that can serve taps above the
/// public vibrator path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VendorKind {
    Oppo,
    RichTap,
}

/// RichTap engine version as reported by the vendor
/// interface, in thousandths (`1600` = 1.6). The reference
/// interface reports a numeric engine version; Xiaomi's
/// MiHaptic player reports a string version, parsed to the
/// same scale by [`parse_version_milli`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RichTapVersion {
    Engine(u16),
    MiHaptic(u16),
}

/// Vendor haptics presence, probed by the launcher.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct VendorCaps {
    /// OPPO linear-motor vendor clicks are available.
    pub oppo_linear_motor: bool,
    /// RichTap interface present, with its reported version.
    pub richtap: Option<RichTapVersion>,
}

/// HE 1 support gate for RichTap taps: the reference engine
/// accepts HE 1 from 1.6; Xiaomi's MiHaptic player is
/// verified with HE 1 on its 2.0-class string version.
pub fn richtap_he1(version: RichTapVersion) -> bool {
    match version {
        RichTapVersion::Engine(milli) => milli >= 1600,
        RichTapVersion::MiHaptic(milli) => milli >= 2000,
    }
}

/// Parses a dotted version string (`"2.0"`, `"1.6.3"`) to
/// thousandths of its major.minor (`2000`, `1600`). Extra
/// components are ignored; a string with no leading numeric
/// major.minor pair yields `None`.
pub fn parse_version_milli(text: &str) -> Option<u16> {
    let mut parts = text.trim().split('.');
    let major: u32 = parts.next()?.parse().ok()?;
    let minor: u32 = parts.next().unwrap_or("0").parse().ok()?;
    let milli = major.checked_mul(1000)?.checked_add(minor.checked_mul(100)?)?;
    u16::try_from(milli).ok()
}

impl MotorCaps {
    pub fn supports_primitive(&self, id: u8) -> bool {
        id < 32 && (self.primitive_mask >> id) & 1 == 1
    }

    pub fn supports_effect(&self, id: u8) -> bool {
        id < 32 && (self.effect_mask >> id) & 1 == 1
    }
}

/// `UIImpactFeedbackGenerator.FeedbackStyle` raw values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImpactStyle {
    Light,
    Medium,
    Heavy,
    Soft,
    Rigid,
}

impl ImpactStyle {
    pub fn from_raw(raw: i64) -> Self {
        match raw {
            0 => Self::Light,
            2 => Self::Heavy,
            3 => Self::Soft,
            4 => Self::Rigid,
            _ => Self::Medium,
        }
    }

    /// Relative strength of the style at intensity 1.0.
    fn base_strength(self) -> f32 {
        match self {
            Self::Light => 0.35,
            Self::Medium => 0.6,
            Self::Heavy => 1.0,
            Self::Soft => 0.45,
            Self::Rigid => 0.8,
        }
    }

    /// Preferred composition primitive, strongest match first.
    fn primitives(self) -> &'static [u8] {
        match self {
            Self::Light => &[primitive::TICK, primitive::CLICK],
            Self::Medium => &[primitive::CLICK],
            Self::Heavy => &[primitive::THUD, primitive::CLICK],
            Self::Soft => &[primitive::LOW_TICK, primitive::TICK, primitive::CLICK],
            Self::Rigid => &[primitive::CLICK],
        }
    }

    /// Preferred predefined effect, strongest match first.
    fn effects(self) -> &'static [u8] {
        match self {
            Self::Light | Self::Soft => &[effect::TICK, effect::CLICK],
            Self::Medium | Self::Rigid => &[effect::CLICK],
            Self::Heavy => &[effect::HEAVY_CLICK, effect::CLICK],
        }
    }
}

/// `UINotificationFeedbackGenerator.FeedbackType` raw values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotificationKind {
    Success,
    Warning,
    Error,
}

impl NotificationKind {
    pub fn from_raw(raw: i64) -> Self {
        match raw {
            1 => Self::Warning,
            2 => Self::Error,
            _ => Self::Success,
        }
    }

    /// (delay_ms, duration_ms, strength) pulses. The three
    /// kinds stay distinguishable by count and weight on any
    /// motor: success is two light taps, warning two medium
    /// taps, error three heavier taps.
    fn pattern(self) -> &'static [(u16, u16, f32)] {
        match self {
            Self::Success => &[(0, 12, 0.5), (70, 12, 0.5)],
            Self::Warning => &[(0, 18, 0.7), (90, 18, 0.7)],
            Self::Error => &[(0, 22, 0.9), (80, 22, 0.9), (80, 30, 1.0)],
        }
    }
}

/// One guest feedback call, before motor mapping.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum HapticIntent {
    Impact { style: ImpactStyle, intensity: f32 },
    Selection,
    Notification { kind: NotificationKind },
    /// A continuous vibration of `duration_ms` at `strength`
    /// (CoreHaptics continuous events). Sustained vibration
    /// always plays on the public vibrator; see
    /// [`HapticRouter`].
    Sustained { duration_ms: u16, strength: f32 },
}

/// Whether an intent is a single tap or sustained vibration.
/// Vendor adapters serve taps only: the reference RichTap
/// player can miss a stop sent before its worker starts, so
/// sustained vibration stays on Android's vibrator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntentClass {
    Tap,
    Sustained,
}

pub fn classify(intent: HapticIntent) -> IntentClass {
    match intent {
        HapticIntent::Impact { .. } | HapticIntent::Selection => IntentClass::Tap,
        HapticIntent::Notification { .. } | HapticIntent::Sustained { .. } => {
            IntentClass::Sustained
        }
    }
}

/// Effective tap strength of an intent, `None` for sustained
/// intents and for taps below the silence threshold.
fn tap_strength(intent: HapticIntent) -> Option<f32> {
    let strength = match intent {
        HapticIntent::Impact { style, intensity } => {
            style.base_strength() * intensity.clamp(0.0, 1.0)
        }
        HapticIntent::Selection => 0.3,
        HapticIntent::Notification { .. } | HapticIntent::Sustained { .. } => return None,
    };
    (strength >= MIN_STRENGTH).then_some(strength)
}

/// One host-motor request. `Waveform` alternates on/off
/// segments starting with an on segment; amplitudes are
/// 0..=255 and collapse to on/off on motors without amplitude
/// control (the launcher passes them through; Android ignores
/// amplitude there).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VibrationRequest {
    None,
    Primitive {
        id: u8,
        scale_milli: u16,
    },
    Predefined {
        effect: u8,
    },
    Waveform {
        timings_ms: Vec<u16>,
        amplitudes: Vec<u8>,
    },
    /// A tap played through a vendor interface. Only the
    /// router emits this, paired with a public-vibrator
    /// fallback in the same [`PlayPlan`].
    VendorTap {
        vendor: VendorKind,
        scale_milli: u16,
    },
}

/// Below this effective strength an intent is silence: an
/// intensity-0 impact must not buzz.
const MIN_STRENGTH: f32 = 0.02;

fn pulse(strength: f32) -> VibrationRequest {
    let duration = (8.0 + strength * 22.0).round() as u16;
    let amplitude = (strength * 255.0).round().clamp(1.0, 255.0) as u8;
    VibrationRequest::Waveform {
        timings_ms: vec![duration],
        amplitudes: vec![amplitude],
    }
}

/// Maps one intent onto the motor described by `caps`,
/// walking the fallback ladder: supported primitive, else
/// supported predefined effect, else an amplitude pulse
/// (fixed-strength duration pulse when the motor has no
/// amplitude control — same waveform, amplitude ignored by
/// the motor). Notifications always render as waveforms so
/// their multi-tap patterns survive every rung.
pub fn map_intent(intent: HapticIntent, caps: MotorCaps) -> VibrationRequest {
    if !caps.has_vibrator {
        return VibrationRequest::None;
    }
    match intent {
        HapticIntent::Notification { kind } => {
            let mut timings = Vec::new();
            let mut amplitudes = Vec::new();
            for &(delay, duration, strength) in kind.pattern() {
                if delay > 0 {
                    timings.push(delay);
                    amplitudes.push(0);
                }
                timings.push(duration);
                amplitudes.push((strength * 255.0).round() as u8);
            }
            VibrationRequest::Waveform {
                timings_ms: timings,
                amplitudes,
            }
        }
        HapticIntent::Selection => map_strength(
            0.3,
            &[primitive::TICK, primitive::CLICK],
            &[effect::TICK, effect::CLICK],
            caps,
        ),
        HapticIntent::Impact { style, intensity } => {
            let strength = style.base_strength() * intensity.clamp(0.0, 1.0);
            if strength < MIN_STRENGTH {
                return VibrationRequest::None;
            }
            map_strength(strength, style.primitives(), style.effects(), caps)
        }
        HapticIntent::Sustained {
            duration_ms,
            strength,
        } => {
            let strength = strength.clamp(0.0, 1.0);
            if strength < MIN_STRENGTH || duration_ms == 0 {
                return VibrationRequest::None;
            }
            VibrationRequest::Waveform {
                timings_ms: vec![duration_ms],
                amplitudes: vec![(strength * 255.0).round().clamp(1.0, 255.0) as u8],
            }
        }
    }
}

/// Which path serves a tap, in tier order: Android
/// primitives first; on motors without tap primitives,
/// OPPO linear-motor vendor clicks when the vendor feature
/// is present, then RichTap when HE 1 is supported; the
/// public vibrator when a vendor interface is unavailable
/// or rejects a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TapTier {
    Primitives,
    Oppo,
    RichTap,
    PublicVibrator,
}

/// Why a tap landed on a lower tier than the one above it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FallbackReason {
    /// The motor supports neither the click nor the tick
    /// primitive, so the vendor tier was consulted.
    NoTapPrimitives,
    /// No OPPO linear-motor vendor feature on this device.
    OppoFeatureAbsent,
    /// No RichTap interface on this device.
    RichTapUnavailable,
    /// RichTap is present but its version is below the
    /// HE 1 gate.
    RichTapHe1Unsupported,
    /// The vendor interface rejected a tap and is demoted
    /// for the rest of the session.
    VendorRejected(VendorKind),
    /// Sustained vibration always uses the public vibrator.
    SustainedUsesPublicVibrator,
}

/// Picks the tap tier for `caps`, skipping vendors demoted
/// by an earlier rejection. The reason names the gate that
/// decided the outcome: for a vendor tier it is
/// [`FallbackReason::NoTapPrimitives`]; for the public
/// vibrator it is the most specific vendor gate that
/// failed.
pub fn select_tap_tier(
    caps: MotorCaps,
    demoted: &[VendorKind],
) -> (TapTier, Option<FallbackReason>) {
    if caps.supports_primitive(primitive::CLICK) || caps.supports_primitive(primitive::TICK) {
        return (TapTier::Primitives, None);
    }
    let vendor = caps.vendor;
    if vendor.oppo_linear_motor && !demoted.contains(&VendorKind::Oppo) {
        return (TapTier::Oppo, Some(FallbackReason::NoTapPrimitives));
    }
    if let Some(version) = vendor.richtap {
        if richtap_he1(version) && !demoted.contains(&VendorKind::RichTap) {
            return (TapTier::RichTap, Some(FallbackReason::NoTapPrimitives));
        }
    }
    let reason = if demoted.contains(&VendorKind::RichTap) && vendor.richtap.is_some() {
        FallbackReason::VendorRejected(VendorKind::RichTap)
    } else if demoted.contains(&VendorKind::Oppo) && vendor.oppo_linear_motor {
        FallbackReason::VendorRejected(VendorKind::Oppo)
    } else if vendor.richtap.is_some() {
        // Present, not demoted, yet not selected: below HE 1.
        FallbackReason::RichTapHe1Unsupported
    } else if vendor.oppo_linear_motor {
        FallbackReason::VendorRejected(VendorKind::Oppo)
    } else {
        FallbackReason::RichTapUnavailable
    };
    (TapTier::PublicVibrator, Some(reason))
}

/// One routed playback: the request to play, the tier that
/// serves it, and the state changes around it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayPlan {
    pub tier: TapTier,
    /// Release the held vendor tap player before playing
    /// (sustained vibration after vendor taps, so the
    /// vendor service gives the motor back to Android).
    pub release_vendor_first: bool,
    pub request: VibrationRequest,
    /// Public-vibrator request to play when a vendor tap is
    /// rejected. Set only on vendor tiers.
    pub fallback: Option<VibrationRequest>,
    pub reason: Option<FallbackReason>,
}

/// Tap/sustain state machine over the tier ladder. Holds
/// the vendor tap player between taps and releases it
/// before sustained vibration; a vendor rejection demotes
/// that vendor for the session.
#[derive(Debug, Default)]
pub struct HapticRouter {
    vendor_active: Option<VendorKind>,
    demoted: Vec<VendorKind>,
}

impl HapticRouter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn vendor_active(&self) -> Option<VendorKind> {
        self.vendor_active
    }

    /// Records a vendor rejection reported by the launcher:
    /// the vendor is demoted and its player released, so
    /// the next tap re-selects from the remaining tiers.
    pub fn note_vendor_reject(&mut self, vendor: VendorKind) {
        if !self.demoted.contains(&vendor) {
            self.demoted.push(vendor);
        }
        if self.vendor_active == Some(vendor) {
            self.vendor_active = None;
        }
    }

    pub fn route(&mut self, intent: HapticIntent, caps: MotorCaps) -> PlayPlan {
        let public = map_intent(intent, caps);
        if public == VibrationRequest::None {
            return PlayPlan {
                tier: TapTier::PublicVibrator,
                release_vendor_first: false,
                request: VibrationRequest::None,
                fallback: None,
                reason: None,
            };
        }
        if classify(intent) == IntentClass::Sustained {
            let release = self.vendor_active.take().is_some();
            return PlayPlan {
                tier: TapTier::PublicVibrator,
                release_vendor_first: release,
                request: public,
                fallback: None,
                reason: Some(FallbackReason::SustainedUsesPublicVibrator),
            };
        }
        let (tier, reason) = select_tap_tier(caps, &self.demoted);
        match tier {
            TapTier::Oppo | TapTier::RichTap => {
                let vendor = if tier == TapTier::Oppo {
                    VendorKind::Oppo
                } else {
                    VendorKind::RichTap
                };
                let strength = tap_strength(intent).unwrap_or(0.3);
                self.vendor_active = Some(vendor);
                PlayPlan {
                    tier,
                    release_vendor_first: false,
                    request: VibrationRequest::VendorTap {
                        vendor,
                        scale_milli: (strength * 1000.0).round().clamp(1.0, 1000.0) as u16,
                    },
                    fallback: Some(public),
                    reason,
                }
            }
            TapTier::Primitives | TapTier::PublicVibrator => PlayPlan {
                tier,
                release_vendor_first: false,
                request: public,
                fallback: None,
                reason,
            },
        }
    }
}

fn map_strength(
    strength: f32,
    primitives: &[u8],
    effects: &[u8],
    caps: MotorCaps,
) -> VibrationRequest {
    for &id in primitives {
        if caps.supports_primitive(id) {
            return VibrationRequest::Primitive {
                id,
                scale_milli: (strength * 1000.0).round().clamp(1.0, 1000.0) as u16,
            };
        }
    }
    for &id in effects {
        if caps.supports_effect(id) {
            return VibrationRequest::Predefined { effect: id };
        }
    }
    pulse(strength)
}

/// Pending intents the bridge has not drained yet. Bounded:
/// a guest firing impacts every frame must not build an
/// unbounded backlog of stale buzzes.
pub const MAX_PENDING: usize = 4;

/// Enqueues `intent`, coalescing bursts: a new impact or
/// selection replaces a still-pending one of the same kind
/// (latest wins, the motor plays at most one tap per drain
/// anyway), and a full queue evicts its oldest non-
/// notification entry before dropping anything. Notifications
/// are never coalesced away by impacts.
pub fn enqueue(queue: &mut VecDeque<HapticIntent>, intent: HapticIntent) {
    let coalescible = matches!(
        intent,
        HapticIntent::Impact { .. } | HapticIntent::Selection
    );
    if coalescible {
        if let Some(slot) = queue.iter_mut().rev().find(|pending| {
            matches!(
                pending,
                HapticIntent::Impact { .. } | HapticIntent::Selection
            )
        }) {
            *slot = intent;
            return;
        }
    }
    if queue.len() >= MAX_PENDING {
        let evict = queue
            .iter()
            .position(|pending| !matches!(pending, HapticIntent::Notification { .. }))
            .unwrap_or(0);
        queue.remove(evict);
    }
    queue.push_back(intent);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn primitives_caps() -> MotorCaps {
        MotorCaps {
            has_vibrator: true,
            primitive_mask: (1 << primitive::CLICK)
                | (1 << primitive::THUD)
                | (1 << primitive::TICK)
                | (1 << primitive::LOW_TICK),
            effect_mask: (1 << effect::CLICK) | (1 << effect::TICK) | (1 << effect::HEAVY_CLICK),
            amplitude_control: true,
            vendor: VendorCaps::default(),
        }
    }

    fn effects_only_caps() -> MotorCaps {
        MotorCaps {
            has_vibrator: true,
            primitive_mask: 0,
            effect_mask: (1 << effect::CLICK) | (1 << effect::TICK) | (1 << effect::HEAVY_CLICK),
            amplitude_control: true,
            vendor: VendorCaps::default(),
        }
    }

    fn amplitude_only_caps() -> MotorCaps {
        MotorCaps {
            has_vibrator: true,
            primitive_mask: 0,
            effect_mask: 0,
            amplitude_control: true,
            vendor: VendorCaps::default(),
        }
    }

    fn bare_caps() -> MotorCaps {
        MotorCaps {
            has_vibrator: true,
            primitive_mask: 0,
            effect_mask: 0,
            amplitude_control: false,
            vendor: VendorCaps::default(),
        }
    }

    fn impact(style: ImpactStyle, intensity: f32) -> HapticIntent {
        HapticIntent::Impact { style, intensity }
    }

    #[test]
    fn styles_map_to_primitives_when_supported() {
        let caps = primitives_caps();
        assert_eq!(
            map_intent(impact(ImpactStyle::Light, 1.0), caps),
            VibrationRequest::Primitive {
                id: primitive::TICK,
                scale_milli: 350
            }
        );
        assert_eq!(
            map_intent(impact(ImpactStyle::Medium, 1.0), caps),
            VibrationRequest::Primitive {
                id: primitive::CLICK,
                scale_milli: 600
            }
        );
        assert_eq!(
            map_intent(impact(ImpactStyle::Heavy, 1.0), caps),
            VibrationRequest::Primitive {
                id: primitive::THUD,
                scale_milli: 1000
            }
        );
        assert_eq!(
            map_intent(impact(ImpactStyle::Soft, 1.0), caps),
            VibrationRequest::Primitive {
                id: primitive::LOW_TICK,
                scale_milli: 450
            }
        );
        assert_eq!(
            map_intent(impact(ImpactStyle::Rigid, 1.0), caps),
            VibrationRequest::Primitive {
                id: primitive::CLICK,
                scale_milli: 800
            }
        );
        assert_eq!(
            map_intent(HapticIntent::Selection, caps),
            VibrationRequest::Primitive {
                id: primitive::TICK,
                scale_milli: 300
            }
        );
    }

    #[test]
    fn intensity_scales_primitive_and_pulse() {
        let caps = primitives_caps();
        assert_eq!(
            map_intent(impact(ImpactStyle::Heavy, 0.5), caps),
            VibrationRequest::Primitive {
                id: primitive::THUD,
                scale_milli: 500
            }
        );
        assert_eq!(
            map_intent(impact(ImpactStyle::Heavy, 0.0), caps),
            VibrationRequest::None
        );
        // Out-of-range intensities clamp instead of wrapping.
        assert_eq!(
            map_intent(impact(ImpactStyle::Heavy, 4.0), caps),
            VibrationRequest::Primitive {
                id: primitive::THUD,
                scale_milli: 1000
            }
        );
        match map_intent(impact(ImpactStyle::Medium, 0.5), amplitude_only_caps()) {
            VibrationRequest::Waveform {
                timings_ms,
                amplitudes,
            } => {
                assert_eq!(timings_ms, vec![15]);
                assert_eq!(amplitudes, vec![77]);
            }
            other => panic!("expected waveform, got {other:?}"),
        }
    }

    #[test]
    fn unsupported_primitive_falls_to_next_rung() {
        // TICK unsupported, CLICK supported: light lands on CLICK.
        let mut caps = primitives_caps();
        caps.primitive_mask &= !(1 << primitive::TICK);
        assert_eq!(
            map_intent(impact(ImpactStyle::Light, 1.0), caps),
            VibrationRequest::Primitive {
                id: primitive::CLICK,
                scale_milli: 350
            }
        );
        // No primitives at all: predefined effects carry it.
        let caps = effects_only_caps();
        assert_eq!(
            map_intent(impact(ImpactStyle::Light, 1.0), caps),
            VibrationRequest::Predefined {
                effect: effect::TICK
            }
        );
        assert_eq!(
            map_intent(impact(ImpactStyle::Heavy, 1.0), caps),
            VibrationRequest::Predefined {
                effect: effect::HEAVY_CLICK
            }
        );
        assert_eq!(
            map_intent(HapticIntent::Selection, caps),
            VibrationRequest::Predefined {
                effect: effect::TICK
            }
        );
    }

    #[test]
    fn bare_motor_gets_duration_pulses() {
        for caps in [amplitude_only_caps(), bare_caps()] {
            match map_intent(impact(ImpactStyle::Heavy, 1.0), caps) {
                VibrationRequest::Waveform {
                    timings_ms,
                    amplitudes,
                } => {
                    assert_eq!(timings_ms, vec![30]);
                    assert_eq!(amplitudes, vec![255]);
                }
                other => panic!("expected waveform, got {other:?}"),
            }
            match map_intent(impact(ImpactStyle::Light, 1.0), caps) {
                VibrationRequest::Waveform { timings_ms, .. } => {
                    assert!(timings_ms[0] < 30, "light pulse shorter than heavy");
                }
                other => panic!("expected waveform, got {other:?}"),
            }
        }
    }

    #[test]
    fn notifications_are_distinct_patterns_on_every_rung() {
        for caps in [
            primitives_caps(),
            effects_only_caps(),
            amplitude_only_caps(),
            bare_caps(),
        ] {
            let success = map_intent(
                HapticIntent::Notification {
                    kind: NotificationKind::Success,
                },
                caps,
            );
            let warning = map_intent(
                HapticIntent::Notification {
                    kind: NotificationKind::Warning,
                },
                caps,
            );
            let error = map_intent(
                HapticIntent::Notification {
                    kind: NotificationKind::Error,
                },
                caps,
            );
            assert_ne!(success, warning);
            assert_ne!(warning, error);
            assert_ne!(success, error);
            match &error {
                VibrationRequest::Waveform {
                    timings_ms,
                    amplitudes,
                } => {
                    assert_eq!(timings_ms.len(), 5);
                    assert_eq!(amplitudes.len(), 5);
                    assert_eq!(amplitudes[1], 0, "gap segment is silent");
                }
                other => panic!("expected waveform, got {other:?}"),
            }
        }
    }

    #[test]
    fn no_vibrator_means_silence() {
        let caps = MotorCaps::default();
        assert_eq!(
            map_intent(impact(ImpactStyle::Heavy, 1.0), caps),
            VibrationRequest::None
        );
        assert_eq!(
            map_intent(HapticIntent::Selection, caps),
            VibrationRequest::None
        );
        assert_eq!(
            map_intent(
                HapticIntent::Notification {
                    kind: NotificationKind::Error
                },
                caps
            ),
            VibrationRequest::None
        );
    }

    #[test]
    fn raw_values_round_trip() {
        assert_eq!(ImpactStyle::from_raw(0), ImpactStyle::Light);
        assert_eq!(ImpactStyle::from_raw(1), ImpactStyle::Medium);
        assert_eq!(ImpactStyle::from_raw(2), ImpactStyle::Heavy);
        assert_eq!(ImpactStyle::from_raw(3), ImpactStyle::Soft);
        assert_eq!(ImpactStyle::from_raw(4), ImpactStyle::Rigid);
        assert_eq!(ImpactStyle::from_raw(99), ImpactStyle::Medium);
        assert_eq!(NotificationKind::from_raw(0), NotificationKind::Success);
        assert_eq!(NotificationKind::from_raw(1), NotificationKind::Warning);
        assert_eq!(NotificationKind::from_raw(2), NotificationKind::Error);
    }

    fn vendor_caps(vendor: VendorCaps) -> MotorCaps {
        MotorCaps {
            has_vibrator: true,
            primitive_mask: 0,
            effect_mask: (1 << effect::CLICK) | (1 << effect::TICK),
            amplitude_control: true,
            vendor,
        }
    }

    #[test]
    fn tier_table_primitive_motor_uses_primitives() {
        let mut caps = primitives_caps();
        caps.vendor = VendorCaps {
            oppo_linear_motor: true,
            richtap: Some(RichTapVersion::Engine(2000)),
        };
        assert_eq!(select_tap_tier(caps, &[]), (TapTier::Primitives, None));
        // A tick-only motor still counts as a primitive motor.
        let mut tick_only = vendor_caps(caps.vendor);
        tick_only.primitive_mask = 1 << primitive::TICK;
        assert_eq!(select_tap_tier(tick_only, &[]).0, TapTier::Primitives);
    }

    #[test]
    fn tier_table_no_primitives_oppo_then_richtap() {
        let both = vendor_caps(VendorCaps {
            oppo_linear_motor: true,
            richtap: Some(RichTapVersion::Engine(1600)),
        });
        assert_eq!(
            select_tap_tier(both, &[]),
            (TapTier::Oppo, Some(FallbackReason::NoTapPrimitives))
        );
        let richtap_only = vendor_caps(VendorCaps {
            oppo_linear_motor: false,
            richtap: Some(RichTapVersion::MiHaptic(2000)),
        });
        assert_eq!(select_tap_tier(richtap_only, &[]).0, TapTier::RichTap);
    }

    #[test]
    fn tier_table_he1_gate() {
        assert!(richtap_he1(RichTapVersion::Engine(1600)));
        assert!(!richtap_he1(RichTapVersion::Engine(1500)));
        assert!(richtap_he1(RichTapVersion::MiHaptic(2000)));
        assert!(!richtap_he1(RichTapVersion::MiHaptic(1900)));
        assert_eq!(parse_version_milli("2.0"), Some(2000));
        assert_eq!(parse_version_milli("1.6.3"), Some(1600));
        assert_eq!(parse_version_milli(" 2.1 "), Some(2100));
        assert_eq!(parse_version_milli(""), None);
        assert_eq!(parse_version_milli("beta"), None);
        assert_eq!(parse_version_milli("2.x"), None);

        let below_he1 = vendor_caps(VendorCaps {
            oppo_linear_motor: false,
            richtap: Some(RichTapVersion::Engine(1500)),
        });
        assert_eq!(
            select_tap_tier(below_he1, &[]),
            (
                TapTier::PublicVibrator,
                Some(FallbackReason::RichTapHe1Unsupported)
            )
        );
        let no_vendor = vendor_caps(VendorCaps::default());
        assert_eq!(
            select_tap_tier(no_vendor, &[]),
            (
                TapTier::PublicVibrator,
                Some(FallbackReason::RichTapUnavailable)
            )
        );
    }

    #[test]
    fn tier_table_vendor_reject_falls_to_public() {
        let mut router = HapticRouter::new();
        let caps = vendor_caps(VendorCaps {
            oppo_linear_motor: true,
            richtap: Some(RichTapVersion::Engine(1600)),
        });
        let plan = router.route(impact(ImpactStyle::Medium, 1.0), caps);
        assert_eq!(plan.tier, TapTier::Oppo);
        assert_eq!(
            plan.request,
            VibrationRequest::VendorTap {
                vendor: VendorKind::Oppo,
                scale_milli: 600
            }
        );
        assert_eq!(
            plan.fallback,
            Some(VibrationRequest::Predefined {
                effect: effect::CLICK
            })
        );
        assert_eq!(router.vendor_active(), Some(VendorKind::Oppo));

        // OPPO rejects: RichTap serves the next tap.
        router.note_vendor_reject(VendorKind::Oppo);
        assert_eq!(router.vendor_active(), None);
        let plan = router.route(impact(ImpactStyle::Medium, 1.0), caps);
        assert_eq!(plan.tier, TapTier::RichTap);

        // RichTap rejects too: public vibrator, typed reason.
        router.note_vendor_reject(VendorKind::RichTap);
        let plan = router.route(impact(ImpactStyle::Medium, 1.0), caps);
        assert_eq!(plan.tier, TapTier::PublicVibrator);
        assert_eq!(
            plan.reason,
            Some(FallbackReason::VendorRejected(VendorKind::RichTap))
        );
        assert_eq!(
            plan.request,
            VibrationRequest::Predefined {
                effect: effect::CLICK
            }
        );
        assert_eq!(plan.fallback, None);
    }

    #[test]
    fn sustained_always_public_and_releases_vendor_first() {
        let mut router = HapticRouter::new();
        let caps = vendor_caps(VendorCaps {
            oppo_linear_motor: false,
            richtap: Some(RichTapVersion::MiHaptic(2000)),
        });
        let plan = router.route(HapticIntent::Selection, caps);
        assert_eq!(plan.tier, TapTier::RichTap);
        assert_eq!(router.vendor_active(), Some(VendorKind::RichTap));

        // A notification pattern is sustained-class: public
        // vibrator, vendor player released first.
        let plan = router.route(
            HapticIntent::Notification {
                kind: NotificationKind::Success,
            },
            caps,
        );
        assert_eq!(plan.tier, TapTier::PublicVibrator);
        assert!(plan.release_vendor_first);
        assert_eq!(
            plan.reason,
            Some(FallbackReason::SustainedUsesPublicVibrator)
        );
        assert!(matches!(plan.request, VibrationRequest::Waveform { .. }));
        assert_eq!(router.vendor_active(), None);

        // Sustained with no vendor held: no release needed.
        let plan = router.route(
            HapticIntent::Sustained {
                duration_ms: 400,
                strength: 0.8,
            },
            caps,
        );
        assert_eq!(plan.tier, TapTier::PublicVibrator);
        assert!(!plan.release_vendor_first);
        assert_eq!(
            plan.request,
            VibrationRequest::Waveform {
                timings_ms: vec![400],
                amplitudes: vec![204],
            }
        );

        // The vendor tier serves taps again after sustained.
        let plan = router.route(impact(ImpactStyle::Heavy, 1.0), caps);
        assert_eq!(plan.tier, TapTier::RichTap);
    }

    #[test]
    fn router_primitive_motor_never_touches_vendor() {
        let mut router = HapticRouter::new();
        let mut caps = primitives_caps();
        caps.vendor = VendorCaps {
            oppo_linear_motor: true,
            richtap: Some(RichTapVersion::Engine(2000)),
        };
        let plan = router.route(impact(ImpactStyle::Heavy, 1.0), caps);
        assert_eq!(plan.tier, TapTier::Primitives);
        assert_eq!(
            plan.request,
            VibrationRequest::Primitive {
                id: primitive::THUD,
                scale_milli: 1000
            }
        );
        assert_eq!(router.vendor_active(), None);
        // Silent taps change no state.
        let plan = router.route(impact(ImpactStyle::Heavy, 0.0), caps);
        assert_eq!(plan.request, VibrationRequest::None);
        assert!(!plan.release_vendor_first);
    }

    #[test]
    fn queue_coalesces_bursts_and_stays_bounded() {
        let mut queue = VecDeque::new();
        for _ in 0..50 {
            enqueue(&mut queue, impact(ImpactStyle::Light, 1.0));
        }
        assert_eq!(queue.len(), 1, "rapid impacts coalesce to the latest");
        enqueue(&mut queue, impact(ImpactStyle::Heavy, 1.0));
        assert_eq!(queue.len(), 1);
        assert_eq!(queue[0], impact(ImpactStyle::Heavy, 1.0));

        // Notifications queue behind, never coalesced away.
        for _ in 0..10 {
            enqueue(
                &mut queue,
                HapticIntent::Notification {
                    kind: NotificationKind::Success,
                },
            );
        }
        assert!(queue.len() <= MAX_PENDING);
        assert!(queue
            .iter()
            .any(|i| matches!(i, HapticIntent::Notification { .. })));

        // A fresh impact after notifications still lands.
        enqueue(&mut queue, impact(ImpactStyle::Medium, 1.0));
        assert!(queue.len() <= MAX_PENDING);
        assert_eq!(*queue.back().unwrap(), impact(ImpactStyle::Medium, 1.0));
    }
}
