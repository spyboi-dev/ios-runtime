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

    public native int nativeInit();

    public native int nativeLaunch();

    /** Loads an .ipa from its bytes and runs its launch sequence. Returns 0 on success. */
    public native int nativeLoadIpa(byte[] ipa);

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

    /**
     * Home: delivers resign-active then enter-background
     * to the guest, state preserved. Returns lifecycle
     * steps delivered (0 on a repeat Home), negative with
     * no guest session.
     */
    public native int nativeGuestHome();

    /**
     * Return after Home: delivers will-enter-foreground
     * then did-become-active. Returns steps delivered (0
     * when already active), negative with no session.
     */
    public native int nativeGuestReturn();

    /**
     * A completed left-edge back: the guest navigation
     * surface pops. Returns 1 when a controller popped,
     * 0 when no visible stack could pop, negative with
     * no session. Never backgrounds the guest.
     */
    public native int nativeGuestEdgeBack();

    /** 0 active, 1 backgrounded by Home, negative with no session. */
    public native int nativeGuestLifecycleState();

    /** Per-app sandbox directory for later launches. */
    public native int nativeSetSandboxDir(String path);

    /** Saves a named snapshot of the app's sandbox state. */
    public native int nativeSnapshotCreate(String appId, String name, String snapshotsDir);

    /** Restores a named snapshot into the app's sandbox. */
    public native int nativeSnapshotRestore(String appId, String name, String snapshotsDir);

    /** One snapshot per line: name, created time, bytes. */
    public native String nativeSnapshotList(String appId, String snapshotsDir);

    public native int nativeSnapshotDelete(String appId, String name, String snapshotsDir);
}
