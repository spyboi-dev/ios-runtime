package dev.spyboy.iosruntime;

import android.content.Context;
import android.os.Build;
import android.os.VibrationAttributes;
import android.os.VibrationEffect;
import android.os.Vibrator;
import android.os.VibratorManager;

/**
 * Plays guest haptic requests on the device motor. At start
 * it probes the motor (composition primitives, predefined
 * effects, amplitude control) and reports the capability
 * masks to the native ladder; each frame-loop poll pulls at
 * most one encoded request and plays it. A new request
 * replaces whatever is playing — Vibrator semantics already
 * cancel the previous effect, so rapid guest impacts stay
 * one tap deep. Pure mapping/decoding lives in
 * {@link Haptics} and the native ladder; this class is the
 * thin Android glue.
 */
public class HapticPlayer {
    private final RuntimeBridge bridge;
    private final Vibrator vibrator;
    private final int[] pullBuffer = new int[32];

    public HapticPlayer(Context context, RuntimeBridge bridge) {
        this.bridge = bridge;
        Vibrator found = null;
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            VibratorManager manager =
                    (VibratorManager) context.getSystemService(Context.VIBRATOR_MANAGER_SERVICE);
            if (manager != null) {
                found = manager.getDefaultVibrator();
            }
        } else {
            found = (Vibrator) context.getSystemService(Context.VIBRATOR_SERVICE);
        }
        this.vibrator = found;
    }

    /** Probes the motor and reports caps to the native side. */
    public void start() {
        boolean hasVibrator = vibrator != null && vibrator.hasVibrator();
        int primitiveMask = 0;
        int effectMask = 0;
        boolean amplitudeControl = false;
        if (hasVibrator) {
            amplitudeControl = vibrator.hasAmplitudeControl();
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                boolean[] primitives = new boolean[Haptics.PRIMITIVE_IDS.length];
                for (int i = 0; i < Haptics.PRIMITIVE_IDS.length; i++) {
                    primitives[i] = vibrator.areAllPrimitivesSupported(Haptics.PRIMITIVE_IDS[i]);
                }
                primitiveMask = Haptics.maskOf(Haptics.PRIMITIVE_IDS, primitives);
            }
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                int[] support = vibrator.areEffectsSupported(Haptics.EFFECT_IDS);
                boolean[] effects = new boolean[Haptics.EFFECT_IDS.length];
                for (int i = 0; i < effects.length && i < support.length; i++) {
                    effects[i] = support[i] == Vibrator.VIBRATION_EFFECT_SUPPORT_YES;
                }
                effectMask = Haptics.maskOf(Haptics.EFFECT_IDS, effects);
            }
        }
        bridge.nativeSetHapticCaps(primitiveMask, effectMask,
                amplitudeControl ? 1 : 0, hasVibrator ? 1 : 0);
    }

    /** Pulls and plays one pending request, if any. */
    public void poll() {
        if (vibrator == null || !vibrator.hasVibrator()) {
            return;
        }
        int count = bridge.nativePullHaptic(pullBuffer);
        if (count <= 0) {
            return;
        }
        play(Haptics.decode(pullBuffer, count));
    }

    private void play(Haptics.Request request) {
        VibrationEffect effect = null;
        switch (request.kind) {
            case Haptics.Request.PRIMITIVE:
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                    effect = VibrationEffect.startComposition()
                            .addPrimitive(request.id, request.scale)
                            .compose();
                }
                break;
            case Haptics.Request.PREDEFINED:
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                    effect = VibrationEffect.createPredefined(request.id);
                }
                break;
            case Haptics.Request.WAVEFORM:
                effect = VibrationEffect.createWaveform(
                        request.timings, request.amplitudes, -1);
                break;
            default:
                break;
        }
        if (effect == null) {
            return;
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            vibrator.vibrate(effect, VibrationAttributes.createForUsage(
                    VibrationAttributes.USAGE_TOUCH));
        } else {
            vibrator.vibrate(effect);
        }
    }
}
