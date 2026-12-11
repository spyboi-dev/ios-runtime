package dev.spyboy.iosruntime;

/**
 * Pure haptics helpers shared by the player and its JVM
 * tests: motor-capability masks for the native fallback
 * ladder, and decoding of the native request encoding
 * (see crates/android-bridge/src/haptics.rs). No Android
 * types here; {@link HapticPlayer} owns the Vibrator calls.
 */
public final class Haptics {

    /** Primitive ids probed on the motor, ascending. */
    public static final int[] PRIMITIVE_IDS = {1, 2, 3, 4, 5, 6, 7, 8};

    /** Predefined effect ids probed on the motor, ascending. */
    public static final int[] EFFECT_IDS = {0, 1, 2, 5};

    private Haptics() {
    }

    /** One bit per supported id: {@code mask |= 1 << id}. */
    public static int maskOf(int[] ids, boolean[] supported) {
        int mask = 0;
        for (int i = 0; i < ids.length && i < supported.length; i++) {
            if (supported[i]) {
                mask |= 1 << ids[i];
            }
        }
        return mask;
    }

    /**
     * Parses a dotted version string ({@code "2.0"},
     * {@code "1.6.3"}) to thousandths of its major.minor
     * ({@code 2000}, {@code 1600}); -1 when the string has
     * no leading numeric major.minor pair. Mirrors the
     * native {@code parse_version_milli}.
     */
    public static int parseVersionMilli(String text) {
        if (text == null) {
            return -1;
        }
        String[] parts = text.trim().split("\\.", -1);
        if (parts.length == 0 || parts[0].isEmpty()) {
            return -1;
        }
        try {
            int major = Integer.parseInt(parts[0]);
            int minor = parts.length > 1 ? Integer.parseInt(parts[1]) : 0;
            if (major < 0 || minor < 0) {
                return -1;
            }
            return major * 1000 + minor * 100;
        } catch (NumberFormatException e) {
            return -1;
        }
    }

    /** Decoded native request. Kinds mirror the Rust encoding. */
    public static final class Request {
        public static final int NONE = 0;
        public static final int PRIMITIVE = 1;
        public static final int PREDEFINED = 2;
        public static final int WAVEFORM = 3;
        /** OPPO vendor tap, fallback nested behind it. */
        public static final int OPPO_TAP = 4;
        /** RichTap vendor tap, fallback nested behind it. */
        public static final int RICHTAP_TAP = 5;
        /** Sustained waveform: release the vendor player first. */
        public static final int SUSTAINED_RELEASE = 6;

        public final int kind;
        /** Primitive or effect id, by kind. */
        public final int id;
        /** Primitive or vendor-tap scale 0..1. */
        public final float scale;
        /** Waveform segments (ms), alternating on/off from on. */
        public final long[] timings;
        /** Waveform amplitudes 0..255, parallel to timings. */
        public final int[] amplitudes;
        /** Public-vibrator fallback for vendor taps, else null. */
        public final Request fallback;

        private Request(int kind, int id, float scale, long[] timings, int[] amplitudes) {
            this(kind, id, scale, timings, amplitudes, null);
        }

        private Request(int kind, int id, float scale, long[] timings, int[] amplitudes,
                Request fallback) {
            this.kind = kind;
            this.id = id;
            this.scale = scale;
            this.timings = timings;
            this.amplitudes = amplitudes;
            this.fallback = fallback;
        }

        static Request none() {
            return new Request(NONE, 0, 0f, new long[0], new int[0]);
        }
    }

    /**
     * Decodes {@code count} ints written by nativePullHaptic.
     * Malformed input decodes to NONE rather than throwing:
     * a bad haptic must never take the frame loop down.
     */
    public static Request decode(int[] encoded, int count) {
        if (encoded == null || count <= 0 || count > encoded.length) {
            return Request.none();
        }
        switch (encoded[0]) {
            case Request.PRIMITIVE:
                if (count < 3) {
                    return Request.none();
                }
                return new Request(Request.PRIMITIVE, encoded[1],
                        Math.max(0, Math.min(1000, encoded[2])) / 1000f,
                        new long[0], new int[0]);
            case Request.PREDEFINED:
                if (count < 2) {
                    return Request.none();
                }
                return new Request(Request.PREDEFINED, encoded[1], 0f,
                        new long[0], new int[0]);
            case Request.WAVEFORM:
            case Request.SUSTAINED_RELEASE: {
                if (count < 2) {
                    return Request.none();
                }
                int segments = encoded[1];
                if (segments <= 0 || count < 2 + segments * 2) {
                    return Request.none();
                }
                long[] timings = new long[segments];
                int[] amplitudes = new int[segments];
                for (int i = 0; i < segments; i++) {
                    timings[i] = Math.max(0, encoded[2 + i * 2]);
                    amplitudes[i] = Math.max(0, Math.min(255, encoded[3 + i * 2]));
                }
                return new Request(encoded[0], 0, 0f, timings, amplitudes);
            }
            case Request.OPPO_TAP:
            case Request.RICHTAP_TAP: {
                // [kind, scale_milli, fallback_len, fallback...]
                if (count < 3) {
                    return Request.none();
                }
                int fallbackLen = encoded[2];
                if (fallbackLen <= 0 || count < 3 + fallbackLen) {
                    return Request.none();
                }
                int[] fallbackEncoded = new int[fallbackLen];
                System.arraycopy(encoded, 3, fallbackEncoded, 0, fallbackLen);
                Request fallback = decode(fallbackEncoded, fallbackLen);
                if (fallback.kind == Request.OPPO_TAP
                        || fallback.kind == Request.RICHTAP_TAP) {
                    return Request.none();
                }
                return new Request(encoded[0], 0,
                        Math.max(0, Math.min(1000, encoded[1])) / 1000f,
                        new long[0], new int[0], fallback);
            }
            default:
                return Request.none();
        }
    }
}
