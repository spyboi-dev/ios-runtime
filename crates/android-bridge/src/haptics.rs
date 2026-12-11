//! Host haptics store: the bridge side of guest feedback.
//!
//! Guest feedback generators enqueue intents in the UIKit
//! runtime's bounded queue. The launcher reports the device
//! motor's capabilities once (JNI `nativeSetHapticCaps`) and
//! polls for work each frame (`nativePullHaptic`); each poll
//! drains one intent, maps it through the uikit haptics
//! ladder against the reported caps, and encodes the request
//! as a flat int array the launcher plays through Vibrator.
//! Mapping lives in `uikit::haptics` (pure, unit-tested);
//! this module only stores caps and encodes.

use std::sync::Mutex;
use uikit::haptics::{
    HapticIntent, HapticRouter, MotorCaps, PlayPlan, VendorKind, VibrationRequest,
};

static CAPS: Mutex<MotorCaps> = Mutex::new(MotorCaps {
    has_vibrator: false,
    primitive_mask: 0,
    effect_mask: 0,
    amplitude_control: false,
    vendor: uikit::haptics::VendorCaps {
        oppo_linear_motor: false,
        richtap: None,
    },
});

/// Tap/sustain router state (held vendor player, demoted
/// vendors). Reset whenever the launcher reports a fresh
/// capability profile.
static ROUTER: Mutex<Option<HapticRouter>> = Mutex::new(None);

/// Records the launcher-reported motor capabilities. Called
/// once at launcher start; later calls replace the profile
/// and reset the vendor router.
pub fn set_caps(caps: MotorCaps) {
    *CAPS.lock().unwrap() = caps;
    *ROUTER.lock().unwrap() = Some(HapticRouter::new());
}

/// Records a vendor tap rejection reported by the launcher
/// (`kind` is the encoding kind: 4 = OPPO, 5 = RichTap).
/// The vendor is demoted for the session; unknown kinds
/// are ignored.
pub fn report_vendor_reject(kind: i32) {
    let vendor = match kind {
        4 => VendorKind::Oppo,
        5 => VendorKind::RichTap,
        _ => return,
    };
    if let Some(router) = ROUTER.lock().unwrap().as_mut() {
        router.note_vendor_reject(vendor);
    }
}

pub fn caps() -> MotorCaps {
    *CAPS.lock().unwrap()
}

/// Encodes a public-vibrator request as `[kind, ...]`:
/// 0 = none, 1 = primitive `[1, id, scale_milli]`,
/// 2 = predefined `[2, effect]`,
/// 3 = waveform `[3, count, timing0, amplitude0, ...]`.
/// Vendor taps are encoded by [`encode_plan`], never here.
pub fn encode(request: &VibrationRequest) -> Vec<i32> {
    match request {
        VibrationRequest::None => vec![0],
        VibrationRequest::Primitive { id, scale_milli } => {
            vec![1, *id as i32, *scale_milli as i32]
        }
        VibrationRequest::Predefined { effect } => vec![2, *effect as i32],
        VibrationRequest::Waveform {
            timings_ms,
            amplitudes,
        } => {
            let mut out = vec![3, timings_ms.len() as i32];
            for (timing, amplitude) in timings_ms.iter().zip(amplitudes.iter()) {
                out.push(*timing as i32);
                out.push(*amplitude as i32);
            }
            out
        }
        VibrationRequest::VendorTap { .. } => vec![0],
    }
}

/// Encodes a routed plan. Vendor taps carry their public
/// fallback nested behind them:
/// `[4|5, scale_milli, fallback_len, fallback...]` (4 =
/// OPPO, 5 = RichTap). A sustained waveform that must
/// release the vendor player first uses kind 6 with the
/// waveform body of kind 3. Everything else is [`encode`].
pub fn encode_plan(plan: &PlayPlan) -> Vec<i32> {
    match &plan.request {
        VibrationRequest::VendorTap { vendor, scale_milli } => {
            let kind = match vendor {
                VendorKind::Oppo => 4,
                VendorKind::RichTap => 5,
            };
            let fallback = plan
                .fallback
                .as_ref()
                .map(encode)
                .unwrap_or_else(|| vec![0]);
            let mut out = vec![kind, *scale_milli as i32, fallback.len() as i32];
            out.extend(fallback);
            out
        }
        VibrationRequest::Waveform { .. } if plan.release_vendor_first => {
            let mut out = encode(&plan.request);
            out[0] = 6;
            out
        }
        request => encode(request),
    }
}

/// Intents drained from the guest session but not yet
/// pulled by the launcher. The session queue is taken whole
/// on each poll (one borrow), so leftovers wait here.
static PENDING: Mutex<std::collections::VecDeque<HapticIntent>> =
    Mutex::new(std::collections::VecDeque::new());

/// Moves freshly drained guest intents into the pending set,
/// re-applying the bounded coalescing queue so a stalled
/// launcher poll cannot accumulate stale buzzes either.
pub fn push_intents(intents: std::collections::VecDeque<HapticIntent>) {
    let mut pending = PENDING.lock().unwrap();
    for intent in intents {
        uikit::haptics::enqueue(&mut pending, intent);
    }
}

/// Maps and encodes the next pending intent, skipping
/// intents that map to silence (intensity 0, no vibrator) so
/// one poll never reports "nothing" while playable work
/// waits behind a silent intent. Returns `[0]` when nothing
/// playable is pending.
pub fn next_encoded() -> Vec<i32> {
    let caps = caps();
    let mut pending = PENDING.lock().unwrap();
    let mut router_guard = ROUTER.lock().unwrap();
    let router = router_guard.get_or_insert_with(HapticRouter::new);
    while let Some(intent) = pending.pop_front() {
        let plan = router.route(intent, caps);
        if plan.request != VibrationRequest::None {
            return encode_plan(&plan);
        }
    }
    vec![0]
}

#[cfg(test)]
mod tests {
    use super::*;
    use uikit::haptics::{effect, primitive, ImpactStyle, NotificationKind};

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    fn full_caps() -> MotorCaps {
        MotorCaps {
            has_vibrator: true,
            primitive_mask: (1 << primitive::CLICK)
                | (1 << primitive::THUD)
                | (1 << primitive::TICK),
            effect_mask: 1 << effect::CLICK,
            amplitude_control: true,
            vendor: uikit::haptics::VendorCaps::default(),
        }
    }

    fn richtap_caps() -> MotorCaps {
        MotorCaps {
            has_vibrator: true,
            primitive_mask: 0,
            effect_mask: 1 << effect::CLICK,
            amplitude_control: true,
            vendor: uikit::haptics::VendorCaps {
                oppo_linear_motor: false,
                richtap: Some(uikit::haptics::RichTapVersion::MiHaptic(2000)),
            },
        }
    }

    #[test]
    fn encode_shapes() {
        assert_eq!(encode(&VibrationRequest::None), vec![0]);
        assert_eq!(
            encode(&VibrationRequest::Primitive {
                id: primitive::THUD,
                scale_milli: 500
            }),
            vec![1, 2, 500]
        );
        assert_eq!(
            encode(&VibrationRequest::Predefined {
                effect: effect::CLICK
            }),
            vec![2, 0]
        );
        assert_eq!(
            encode(&VibrationRequest::Waveform {
                timings_ms: vec![12, 70, 12],
                amplitudes: vec![128, 0, 128],
            }),
            vec![3, 3, 12, 128, 70, 0, 12, 128]
        );
    }

    fn test_guard() -> std::sync::MutexGuard<'static, ()> {
        TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[test]
    fn pull_drains_one_playable_intent_per_call() {
        let _guard = test_guard();
        set_caps(full_caps());
        let mut drained = std::collections::VecDeque::new();
        drained.push_back(HapticIntent::Impact {
            style: ImpactStyle::Heavy,
            intensity: 0.0,
        });
        drained.push_back(HapticIntent::Notification {
            kind: NotificationKind::Success,
        });
        drained.push_back(HapticIntent::Impact {
            style: ImpactStyle::Heavy,
            intensity: 1.0,
        });
        push_intents(drained);
        // Coalescing replaces the silent pending impact with
        // the later heavy one, so the primitive plays first
        // and the notification pattern follows.
        assert_eq!(next_encoded(), vec![1, primitive::THUD as i32, 1000]);
        let pattern = next_encoded();
        assert_eq!(pattern[0], 3);
        assert_eq!(pattern[1], 3, "success: pulse, gap, pulse");
        assert_eq!(next_encoded(), vec![0]);
    }

    #[test]
    fn silent_intent_is_skipped_not_reported_empty() {
        let _guard = test_guard();
        set_caps(full_caps());
        let mut drained = std::collections::VecDeque::new();
        drained.push_back(HapticIntent::Impact {
            style: ImpactStyle::Heavy,
            intensity: 0.0,
        });
        drained.push_back(HapticIntent::Notification {
            kind: NotificationKind::Warning,
        });
        push_intents(drained);
        let pattern = next_encoded();
        assert_eq!(pattern[0], 3, "warning plays behind the silent impact");
        assert_eq!(next_encoded(), vec![0]);
    }

    #[test]
    fn vendor_tap_encodes_with_nested_fallback() {
        let _guard = test_guard();
        set_caps(richtap_caps());
        let mut drained = std::collections::VecDeque::new();
        drained.push_back(HapticIntent::Impact {
            style: ImpactStyle::Medium,
            intensity: 1.0,
        });
        push_intents(drained);
        // RichTap tap at 0.6 scale, fallback = predefined CLICK.
        assert_eq!(next_encoded(), vec![5, 600, 2, 2, effect::CLICK as i32]);
        assert_eq!(next_encoded(), vec![0]);
    }

    #[test]
    fn vendor_reject_demotes_to_public_vibrator() {
        let _guard = test_guard();
        set_caps(richtap_caps());
        let mut drained = std::collections::VecDeque::new();
        drained.push_back(HapticIntent::Selection);
        push_intents(drained);
        assert_eq!(next_encoded()[0], 5, "first tap rides RichTap");
        report_vendor_reject(5);
        let mut drained = std::collections::VecDeque::new();
        drained.push_back(HapticIntent::Selection);
        push_intents(drained);
        assert_eq!(
            next_encoded(),
            vec![2, effect::CLICK as i32],
            "after reject the public vibrator serves taps"
        );
    }

    #[test]
    fn sustained_after_vendor_tap_releases_first() {
        let _guard = test_guard();
        set_caps(richtap_caps());
        let mut drained = std::collections::VecDeque::new();
        drained.push_back(HapticIntent::Selection);
        drained.push_back(HapticIntent::Notification {
            kind: NotificationKind::Success,
        });
        push_intents(drained);
        assert_eq!(next_encoded()[0], 5, "tap rides RichTap");
        let sustained = next_encoded();
        assert_eq!(sustained[0], 6, "sustained releases the vendor first");
        assert_eq!(sustained[1], 3, "success: pulse, gap, pulse");
        // Next sustained needs no release (kind 3 again).
        let mut drained = std::collections::VecDeque::new();
        drained.push_back(HapticIntent::Notification {
            kind: NotificationKind::Warning,
        });
        push_intents(drained);
        assert_eq!(next_encoded()[0], 3);
    }

    #[test]
    fn no_caps_reported_means_silence() {
        let _guard = test_guard();
        set_caps(MotorCaps::default());
        let mut drained = std::collections::VecDeque::new();
        drained.push_back(HapticIntent::Selection);
        push_intents(drained);
        assert_eq!(next_encoded(), vec![0]);
    }
}
