package dev.spyboy.iosruntime;

/** JNI bridge to libandroid_bridge.so (crates/android-bridge). */
public class RuntimeBridge {
    static {
        System.loadLibrary("android_bridge");
    }

    /** Opens the startup trail and installs crash-breadcrumb signal handlers. */
    public native int nativeTrailInit(String path);

    /** Records the current startup stage for the trail's signal handler. */
    public native void nativeTrailStage(String stage);

    /** Marks this launch cleanly finished (home shown) for the crash record. */
    public native void nativeCrashMarkClean();

    /** Newest persisted crash record text, or "" when none exists. */
    public native String nativeLatestCrashRecord();

    public native int nativeInit();

    public native int nativeLaunch();

    /** Loads an .ipa from its bytes and runs its launch sequence. Returns 0 on success. */
    public native int nativeLoadIpa(byte[] ipa);

    /**
     * Loads an .ipa from an app-owned file path. Picked
     * documents are copied into app storage first, so the
     * native side only ever receives a real path.
     */
    public native int nativeLoadIpaFile(String path);

    /**
     * User-facing reason the last IPA load failed (unreadable
     * file, parse failure, encrypted executable, launch
     * failure); empty after a successful load.
     */
    public native String nativeLoadError();

    public native int nativeShutdown();

    public native int nativeSetupDemoWindow();

    public native int nativeRenderFrame(int width, int height);

    /**
     * Presents a frame only when the runtime's pacer fires
     * (a guest commit is due, or a display-link tick is
     * due). Returns 1 when a frame was delivered and can
     * be pulled, 0 when the presenter should wait.
     */
    public native int nativePresentIfDue(int width, int height);

    /** Copies the latest RGBA frame into a direct ByteBuffer. Returns bytes copied. */
    public native int nativePullFrame(java.nio.ByteBuffer buffer);

    /** Copies mixed guest audio (44.1 kHz stereo PCM16) into a direct ByteBuffer. Returns bytes copied. */
    public native int nativePullAudio(java.nio.ByteBuffer buffer);

    /** Guest AVAudioSession output volume in thousandths (0..1000). */
    public native int nativeAudioVolumeMilli();

    /**
     * Android media volume changed: sets the guest session
     * volume (thousandths). Returns the applied value.
     */
    public native int nativeSetHostVolumeMilli(int milli);

    /**
     * Reports motor capability masks for the haptics ladder,
     * plus the vendor tier: {@code oppoLinearMotor} flags the
     * OPPO vendor feature; {@code richtapKind} is 0 (absent),
     * 1 (numeric engine version) or 2 (Xiaomi MiHaptic string
     * version), with {@code richtapMilli} the version in
     * thousandths.
     */
    public native void nativeSetHapticCaps(int primitiveMask, int effectMask,
            int amplitudeControl, int hasVibrator,
            int oppoLinearMotor, int richtapKind, int richtapMilli);

    /**
     * Reports that a vendor tap was rejected ({@code kind} is
     * the request encoding kind: 4 = OPPO, 5 = RichTap). The
     * native router demotes that vendor for the session.
     */
    public native void nativeReportHapticVendorReject(int kind);

    /**
     * Pulls the next guest haptic request into {@code out}
     * (encoding in Haptics.decode). Returns ints written,
     * 0 when nothing is pending.
     */
    public native int nativePullHaptic(int[] out);
    /** Audio-played summary line for the diagnostics card. */
    public native String nativeAudioPlayedSummary();

    public native int nativeTouchDown(float x, float y);

    public native int nativeTouchMove(float x, float y);

    /** Returns 1 when the lift pressed a button, 0 otherwise. */
    public native int nativeTouchUp(float x, float y);

    /** Cancels the current touch. Never presses. */
    public native int nativeTouchCancel(float x, float y);

    /** "name\nversion\nbundleId" of the last loaded IPA, or "". */
    public native String nativeLastAppInfo();

    /** 1 when the current window is the guest app's own window. */
    public native int nativeWindowIsGuest();

    /** Why the real launch fell back to the placeholder window. */
    public native String nativeLoadFailure();

    public native int nativeDemoButtonId();

    public native int nativeButtonTapCount(int viewId);

    /** Presses delivered to a guest handler; negative when no guest app runs. */
    public native int nativeGuestPressCount();

    /** Per-app sandbox directory for later launches. */
    public native int nativeSetSandboxDir(String path);

    /** Device time zone id (e.g. Asia/Kolkata) for the guest clock. */
    public native int nativeSetTimeZone(String zone);

    /** Saves a named snapshot of the app's sandbox state. */
    public native int nativeSnapshotCreate(String appId, String name, String snapshotsDir);

    /** Restores a named snapshot into the app's sandbox. */
    public native int nativeSnapshotRestore(String appId, String name, String snapshotsDir);

    /** One snapshot per line: name, created time, bytes. */
    public native String nativeSnapshotList(String appId, String snapshotsDir);

    public native int nativeSnapshotDelete(String appId, String name, String snapshotsDir);
}
