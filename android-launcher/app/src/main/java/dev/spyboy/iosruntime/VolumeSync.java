package dev.spyboy.iosruntime;

/**
 * Two-way sync between the guest AVAudioSession volume
 * (0..1000 milli) and Android's STREAM_MUSIC volume (stream
 * steps). Pure state machine with no Android dependencies so
 * the mapping and echo rules are JVM-testable; AudioOutput
 * owns the AudioManager calls.
 *
 * Single application point: the system stream volume. The
 * AudioTrack gain stays 1.0 while sync is active, so the
 * session volume is never applied twice.
 *
 * Echo suppression: a step we applied ourselves is recorded,
 * so the host report it triggers is not pushed back to the
 * guest; a milli value we pushed to the guest is recorded,
 * so the guest reading it back is not treated as a new
 * guest intent. Only the latest value matters: callers read
 * the current guest milli each tick, so intermediate values
 * never queue.
 */
public final class VolumeSync {

    /** Maps a 0..1 volume to a stream step: round to nearest, clamped. */
    public static int volumeToStep(float volume, int maxStep) {
        if (maxStep <= 0) {
            return 0;
        }
        float clamped = Math.max(0.0f, Math.min(1.0f, volume));
        int step = Math.round(clamped * maxStep);
        return Math.max(0, Math.min(maxStep, step));
    }

    /** Maps guest milli (0..1000) to a stream step. */
    public static int milliToStep(int milli, int maxStep) {
        int clamped = Math.max(0, Math.min(1000, milli));
        return volumeToStep(clamped / 1000.0f, maxStep);
    }

    /** Maps a stream step back to a 0..1 volume. */
    public static float stepToVolume(int step, int maxStep) {
        if (maxStep <= 0) {
            return 0.0f;
        }
        int clamped = Math.max(0, Math.min(maxStep, step));
        return clamped / (float) maxStep;
    }

    /** Maps a stream step to guest milli (0..1000). */
    public static int stepToMilli(int step, int maxStep) {
        return Math.round(stepToVolume(step, maxStep) * 1000.0f);
    }

    /** Last step known to represent the guest's intent. -1 = none yet. */
    private int lastAppliedStep = -1;
    /** Last guest milli observed. -1 = none yet. */
    private int lastGuestMilli = -1;
    /** Last milli pushed to the guest from a host change. -1 = none. */
    private int lastPushedGuestMilli = -1;

    /**
     * Initial sync at audio start: the current guest volume
     * is applied to the system immediately, so a fresh link
     * does not wait for a change. Returns the step to set.
     */
    public synchronized int initialStep(int guestMilli, int maxStep) {
        int step = milliToStep(guestMilli, maxStep);
        lastAppliedStep = step;
        lastGuestMilli = guestMilli;
        return step;
    }

    /**
     * Route change: reapply the current guest volume.
     * Returns the step to set.
     */
    public synchronized int reapplyStep(int guestMilli, int maxStep) {
        int step = milliToStep(guestMilli, maxStep);
        lastAppliedStep = step;
        lastGuestMilli = guestMilli;
        return step;
    }

    /**
     * Guest volume observed. Returns the stream step to set,
     * or -1 when nothing needs applying: unchanged guest
     * value, the echo of a host push, or a step the system
     * is already at. The step is recorded as the guest's
     * intent either way, so a host report of it is not
     * pushed back.
     */
    public synchronized int onGuestMilli(int guestMilli, int currentStep, int maxStep) {
        if (guestMilli == lastGuestMilli) {
            return -1;
        }
        lastGuestMilli = guestMilli;
        if (guestMilli == lastPushedGuestMilli) {
            return -1;
        }
        int step = milliToStep(guestMilli, maxStep);
        lastAppliedStep = step;
        return step == currentStep ? -1 : step;
    }

    /**
     * Host media-volume step observed. Returns the milli to
     * push to the guest, or -1 when the report is the echo
     * of a step we applied ourselves.
     */
    public synchronized int onHostStep(int step, int maxStep) {
        if (step == lastAppliedStep) {
            return -1;
        }
        lastAppliedStep = step;
        int milli = stepToMilli(step, maxStep);
        lastPushedGuestMilli = milli;
        return milli;
    }
}
