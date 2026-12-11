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
        }
    }

    fn effects_only_caps() -> MotorCaps {
        MotorCaps {
            has_vibrator: true,
            primitive_mask: 0,
            effect_mask: (1 << effect::CLICK) | (1 << effect::TICK) | (1 << effect::HEAVY_CLICK),
            amplitude_control: true,
        }
    }

    fn amplitude_only_caps() -> MotorCaps {
        MotorCaps {
            has_vibrator: true,
            primitive_mask: 0,
            effect_mask: 0,
            amplitude_control: true,
        }
    }

    fn bare_caps() -> MotorCaps {
        MotorCaps {
            has_vibrator: true,
            primitive_mask: 0,
            effect_mask: 0,
            amplitude_control: false,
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
