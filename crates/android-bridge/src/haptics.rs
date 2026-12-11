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
use uikit::haptics::{map_intent, HapticIntent, MotorCaps, VibrationRequest};

static CAPS: Mutex<MotorCaps> = Mutex::new(MotorCaps {
    has_vibrator: false,
    primitive_mask: 0,
    effect_mask: 0,
    amplitude_control: false,
});

/// Records the launcher-reported motor capabilities. Called
/// once at launcher start; later calls replace the profile.
pub fn set_caps(caps: MotorCaps) {
    *CAPS.lock().unwrap() = caps;
}

pub fn caps() -> MotorCaps {
    *CAPS.lock().unwrap()
}

/// Encodes a request as `[kind, ...]`:
/// 0 = none, 1 = primitive `[1, id, scale_milli]`,
/// 2 = predefined `[2, effect]`,
/// 3 = waveform `[3, count, timing0, amplitude0, ...]`.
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
    while let Some(intent) = pending.pop_front() {
        let request = map_intent(intent, caps);
        if request != VibrationRequest::None {
            return encode(&request);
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
    fn no_caps_reported_means_silence() {
        let _guard = test_guard();
        set_caps(MotorCaps::default());
        let mut drained = std::collections::VecDeque::new();
        drained.push_back(HapticIntent::Selection);
        push_intents(drained);
        assert_eq!(next_encoded(), vec![0]);
    }
}
