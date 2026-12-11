package dev.spyboy.iosruntime;

import android.content.Context;
import android.os.Build;
import android.os.VibrationAttributes;
import android.os.VibrationEffect;
import android.os.Vibrator;
import android.os.VibratorManager;

import java.lang.reflect.Method;

/**
 * Plays guest haptic requests on the device motor. At start
 * it probes the motor (composition primitives, predefined
 * effects, amplitude control) plus the vendor tier (OPPO
 * linear-motor feature, RichTap engine version) and reports
 * the capability profile to the native ladder; each
 * frame-loop poll pulls at most one encoded request and
 * plays it. Vendor adapters serve taps only: a vendor tap
 * that the vendor interface rejects falls back to the
 * request's nested public-vibrator fallback and reports the
 * rejection so the native router demotes that vendor, and
 * sustained vibration releases the held vendor player
 * before playing on the public vibrator. Vendor access is
 * reflective and fully guarded — any failure reads as
 * "unavailable" or "rejected", never as a crash. Pure
 * mapping/decoding lives in {@link Haptics} and the native
 * ladder; this class is the thin Android glue.
 */
public class HapticPlayer {
    private final Context context;
    private final RuntimeBridge bridge;
    private final Vibrator vibrator;
    private final int[] pullBuffer = new int[32];

    /** Held vendor tap player instance, or null. */
    private Object vendorPlayer;
    /** Encoding kind of the held vendor player (4 or 5). */
    private int vendorKind;

    public HapticPlayer(Context context, RuntimeBridge bridge) {
        this.context = context;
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
        int[] vendor = probeVendor();
        bridge.nativeSetHapticCaps(primitiveMask, effectMask,
                amplitudeControl ? 1 : 0, hasVibrator ? 1 : 0,
                vendor[0], vendor[1], vendor[2]);
    }

    /**
     * Probes the vendor haptics tier reflectively. Returns
     * {@code [oppoLinearMotor, richtapKind, richtapMilli]}:
     * richtapKind 0 = absent, 1 = numeric engine version,
     * 2 = Xiaomi MiHaptic string version. The HE 1 gate
     * itself is decided natively from the reported version.
     */
    private int[] probeVendor() {
        int oppo = 0;
        try {
            if (context.getPackageManager()
                    .hasSystemFeature("com.oppo.hardware.vibrator")) {
                oppo = 1;
            } else {
                Class.forName("com.oppo.vibrator.OppoVibratorManager");
                oppo = 1;
            }
        } catch (Throwable ignored) {
            oppo = 0;
        }
        int richtapKind = 0;
        int richtapMilli = 0;
        Object player = newRichTapPlayer();
        if (player != null) {
            Number engine = invokeNumber(player, "getEngineVersion");
            if (engine != null) {
                richtapKind = 1;
                richtapMilli = Math.round(engine.floatValue() * 1000f);
            } else {
                String version = invokeString(player, "getVersion");
                int milli = Haptics.parseVersionMilli(version);
                if (milli >= 0) {
                    richtapKind = 2;
                    richtapMilli = milli;
                }
            }
        }
        return new int[]{oppo, richtapKind, richtapMilli};
    }

    private Object newRichTapPlayer() {
        String[] candidates = {
                "com.richtap.richtapsdk.RichTapPlayer",
                "com.richtap.haptic.RichTapPlayer",
        };
        for (String name : candidates) {
            try {
                Class<?> type = Class.forName(name);
                try {
                    return type.getConstructor(Context.class).newInstance(context);
                } catch (Throwable ignored) {
                    return type.getDeclaredConstructor().newInstance();
                }
            } catch (Throwable ignored) {
                // Try the next candidate.
            }
        }
        return null;
    }

    private Number invokeNumber(Object target, String method) {
        try {
            Method m = target.getClass().getMethod(method);
            Object value = m.invoke(target);
            return value instanceof Number ? (Number) value : null;
        } catch (Throwable ignored) {
            return null;
        }
    }

    private String invokeString(Object target, String method) {
        try {
            Method m = target.getClass().getMethod(method);
            Object value = m.invoke(target);
            return value instanceof String ? (String) value : null;
        } catch (Throwable ignored) {
            return null;
        }
    }

    /**
     * Plays one tap through the vendor interface named by
     * {@code kind}. Returns false when the vendor interface
     * is unavailable or rejects the call; the caller then
     * plays the public fallback and reports the rejection.
     */
    private boolean playVendorTap(int kind, float scale) {
        try {
            if (vendorPlayer == null || vendorKind != kind) {
                releaseVendor();
                vendorPlayer = kind == Haptics.Request.RICHTAP_TAP
                        ? newRichTapPlayer()
                        : newOppoPlayer();
                vendorKind = kind;
            }
            if (vendorPlayer == null) {
                return false;
            }
            String[] methods = kind == Haptics.Request.RICHTAP_TAP
                    ? new String[]{"playTap", "play", "vibrate"}
                    : new String[]{"vibrateClick", "playClick", "vibrate"};
            for (String name : methods) {
                try {
                    Method m = vendorPlayer.getClass().getMethod(name, float.class);
                    m.invoke(vendorPlayer, scale);
                    return true;
                } catch (NoSuchMethodException ignored) {
                    // Try the next candidate signature.
                }
            }
            return false;
        } catch (Throwable ignored) {
            return false;
        }
    }

    private Object newOppoPlayer() {
        try {
            Class<?> type = Class.forName("com.oppo.vibrator.OppoVibratorManager");
            try {
                return type.getConstructor(Context.class).newInstance(context);
            } catch (Throwable ignored) {
                return type.getDeclaredConstructor().newInstance();
            }
        } catch (Throwable ignored) {
            return null;
        }
    }

    /** Releases the held vendor tap player, if any. */
    private void releaseVendor() {
        if (vendorPlayer == null) {
            return;
        }
        for (String name : new String[]{"release", "stop"}) {
            try {
                vendorPlayer.getClass().getMethod(name).invoke(vendorPlayer);
                break;
            } catch (Throwable ignored) {
                // Best effort: dropping the reference still
                // returns the motor to the public vibrator.
            }
        }
        vendorPlayer = null;
        vendorKind = 0;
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
        if (request.kind == Haptics.Request.OPPO_TAP
                || request.kind == Haptics.Request.RICHTAP_TAP) {
            if (playVendorTap(request.kind, request.scale)) {
                return;
            }
            releaseVendor();
            bridge.nativeReportHapticVendorReject(request.kind);
            if (request.fallback != null) {
                play(request.fallback);
            }
            return;
        }
        if (request.kind == Haptics.Request.SUSTAINED_RELEASE) {
            // Sustained vibration runs on the public vibrator;
            // the vendor service gives the motor back first.
            releaseVendor();
        }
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
            case Haptics.Request.SUSTAINED_RELEASE:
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
