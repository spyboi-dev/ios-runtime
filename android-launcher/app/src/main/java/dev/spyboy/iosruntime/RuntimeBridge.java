package dev.spyboy.iosruntime;

/** JNI bridge to libandroid_bridge.so (crates/android-bridge). */
public class RuntimeBridge {
    static {
        System.loadLibrary("android_bridge");
    }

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
}
