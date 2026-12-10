package dev.spyboy.iosruntime;

import android.content.Context;
import android.content.SharedPreferences;

/**
 * GPU capability check for Metal apps, run before the user needs it.
 *
 * The native bridge answers {@link #nativeGpuCapability()} with one compact
 * line: {@code device=<name>;vulkan=<major.minor>;d32=<0|1>;verdict=<ready|limited>}.
 * The verdict field is optional; without it the verdict derives from the
 * Vulkan version and D32 depth support. The native side answers from the
 * Vulkan capability report (ready when a depth format is selected, limited
 * otherwise); when the library is absent, as in unit tests, the verdict is
 * UNKNOWN and the launcher keeps working.
 *
 * Results cache in SharedPreferences so the home screen paints instantly;
 * {@link #run(Context, boolean)} with {@code force} re-queries the GPU.
 */
public final class GpuCheck {

    public enum Verdict {READY, LIMITED, UNKNOWN}

    public static final class Result {
        public final Verdict verdict;
        public final String deviceName;
        public final String vulkanVersion;
        public final boolean d32Depth;
        public final String raw;

        Result(Verdict verdict, String deviceName, String vulkanVersion,
               boolean d32Depth, String raw) {
            this.verdict = verdict;
            this.deviceName = deviceName;
            this.vulkanVersion = vulkanVersion;
            this.d32Depth = d32Depth;
            this.raw = raw;
        }

        /** The one line the home screen shows. */
        public String verdictLine() {
            switch (verdict) {
                case READY:
                    return "GPU ready for Metal apps";
                case LIMITED:
                    return "GPU limited: Metal apps use CPU rendering";
                default:
                    return "GPU check unavailable";
            }
        }
    }

    private static final String PREFS = "gpu_check";
    private static final String KEY_RAW = "raw";
    private static final String KEY_AT = "at";

    private static final boolean LIBRARY_LOADED = loadLibrary();

    private GpuCheck() {
    }

    private static boolean loadLibrary() {
        try {
            System.loadLibrary("android_bridge");
            return true;
        } catch (UnsatisfiedLinkError | SecurityException e) {
            return false;
        }
    }

    /** JNI: Java_dev_spyboy_iosruntime_GpuCheck_nativeGpuCapability. */
    public static native String nativeGpuCapability();

    /** Parses the native capability line. Pure; never throws. */
    public static Result parse(String raw) {
        if (raw == null || raw.trim().isEmpty()) {
            return new Result(Verdict.UNKNOWN, "", "", false, raw == null ? "" : raw);
        }
        String device = "";
        String vulkan = "";
        boolean d32 = false;
        String verdictField = "";
        for (String part : raw.split(";")) {
            int eq = part.indexOf('=');
            if (eq < 0) {
                continue;
            }
            String key = part.substring(0, eq).trim();
            String value = part.substring(eq + 1).trim();
            switch (key) {
                case "device":
                    device = value;
                    break;
                case "vulkan":
                    vulkan = value;
                    break;
                case "d32":
                    d32 = value.equals("1") || value.equalsIgnoreCase("true");
                    break;
                case "verdict":
                    verdictField = value;
                    break;
                default:
                    break;
            }
        }
        Verdict verdict;
        if (verdictField.equalsIgnoreCase("ready")) {
            verdict = Verdict.READY;
        } else if (verdictField.equalsIgnoreCase("limited")) {
            verdict = Verdict.LIMITED;
        } else if (vulkan.isEmpty() || vulkan.equalsIgnoreCase("none")) {
            verdict = Verdict.UNKNOWN;
        } else {
            verdict = d32 ? Verdict.READY : Verdict.LIMITED;
        }
        return new Result(verdict, device, vulkan, d32, raw);
    }

    /** Calls the native query; null when the native side is unavailable. */
    static String callNative() {
        if (!LIBRARY_LOADED) {
            return null;
        }
        try {
            return nativeGpuCapability();
        } catch (UnsatisfiedLinkError | RuntimeException e) {
            return null;
        }
    }

    /** The cached result, or null when the check has never run. */
    public static Result cached(Context context) {
        SharedPreferences prefs = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE);
        if (!prefs.contains(KEY_RAW)) {
            return null;
        }
        return parse(prefs.getString(KEY_RAW, ""));
    }

    /**
     * Returns the GPU verdict, querying the native bridge and caching the
     * answer. With {@code force} false a cached answer is returned as-is.
     * Safe to call off the main thread; the native query is quick.
     */
    public static Result run(Context context, boolean force) {
        if (!force) {
            Result hit = cached(context);
            if (hit != null) {
                return hit;
            }
        }
        Result result = parse(callNative());
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit()
                .putString(KEY_RAW, result.raw)
                .putLong(KEY_AT, System.currentTimeMillis())
                .apply();
        return result;
    }
}
