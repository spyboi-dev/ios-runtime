package dev.spyboy.iosruntime;

import static org.junit.Assert.assertEquals;

import org.junit.Test;

/** Pure JVM tests for the volume step mapping and echo rules. */
public class VolumeSyncTest {

    @Test
    public void mappingEndsAndMid() {
        assertEquals(0, VolumeSync.milliToStep(0, 15));
        assertEquals(15, VolumeSync.milliToStep(1000, 15));
        assertEquals(8, VolumeSync.milliToStep(500, 15)); // 7.5 rounds up
        assertEquals(0, VolumeSync.stepToMilli(0, 15));
        assertEquals(1000, VolumeSync.stepToMilli(15, 15));
        assertEquals(667, VolumeSync.stepToMilli(10, 15));
    }

    @Test
    public void mappingRoundingEdges() {
        // maxStep 10 keeps the half-step edges exact.
        assertEquals(0, VolumeSync.volumeToStep(0.049f, 10));
        assertEquals(1, VolumeSync.volumeToStep(0.05f, 10)); // 0.5 rounds up
        assertEquals(2, VolumeSync.volumeToStep(0.15f, 10)); // 1.5 rounds up
        assertEquals(3, VolumeSync.volumeToStep(0.25f, 10)); // 2.5 rounds up
        assertEquals(9, VolumeSync.volumeToStep(0.949f, 10));
        assertEquals(10, VolumeSync.volumeToStep(0.96f, 10));
        assertEquals(0, VolumeSync.milliToStep(33, 15)); // 0.495 -> 0
        assertEquals(1, VolumeSync.milliToStep(34, 15)); // 0.51 -> 1
    }

    @Test
    public void mappingClamps() {
        assertEquals(15, VolumeSync.volumeToStep(2.0f, 15));
        assertEquals(0, VolumeSync.volumeToStep(-1.0f, 15));
        assertEquals(15, VolumeSync.milliToStep(5000, 15));
        assertEquals(0, VolumeSync.milliToStep(-5, 15));
        assertEquals(0, VolumeSync.volumeToStep(0.5f, 0));
        assertEquals(0, VolumeSync.stepToMilli(5, 0));
        assertEquals(1000, VolumeSync.stepToMilli(99, 15));
    }

    @Test
    public void initialSyncAppliesCurrentGuestVolume() {
        VolumeSync sync = new VolumeSync();
        assertEquals(15, sync.initialStep(1000, 15));
        // The host report of our own initial set is an echo.
        assertEquals(-1, sync.onHostStep(15, 15));
        // The unchanged guest value needs no reapply.
        assertEquals(-1, sync.onGuestMilli(1000, 15, 15));
    }

    @Test
    public void guestSetAppliesAndItsHostEchoIsSuppressed() {
        VolumeSync sync = new VolumeSync();
        sync.initialStep(1000, 15);
        // Guest lowers to 0.5: step 8 applies.
        assertEquals(8, sync.onGuestMilli(500, 15, 15));
        // The observer report of step 8 is our own set.
        assertEquals(-1, sync.onHostStep(8, 15));
        // Same guest value again: nothing to do.
        assertEquals(-1, sync.onGuestMilli(500, 8, 15));
    }

    @Test
    public void hostKeyPressPushesToGuestAndGuestEchoIsSuppressed() {
        VolumeSync sync = new VolumeSync();
        sync.initialStep(500, 15); // step 8
        // Volume-up key: step 9 -> 600 milli to the guest.
        assertEquals(600, sync.onHostStep(9, 15));
        // The guest now reads 600: our push echoing back.
        assertEquals(-1, sync.onGuestMilli(600, 9, 15));
        // A real guest change after that still applies.
        assertEquals(3, sync.onGuestMilli(200, 9, 15));
    }

    @Test
    public void guestSetToCurrentStepRecordsIntentWithoutApplying() {
        VolumeSync sync = new VolumeSync();
        sync.initialStep(1000, 15);
        // System already at step 8 (another app set it);
        // guest 533 also maps to 8: no set needed, but the
        // step now represents guest intent.
        assertEquals(-1, sync.onGuestMilli(533, 8, 15));
        assertEquals(-1, sync.onHostStep(8, 15));
        // A different host step still pushes.
        assertEquals(467, sync.onHostStep(7, 15));
    }

    @Test
    public void reapplyReturnsStepForCurrentGuestVolume() {
        VolumeSync sync = new VolumeSync();
        sync.initialStep(1000, 15);
        sync.onGuestMilli(500, 15, 15);
        // Route change: guest volume applies again.
        assertEquals(8, sync.reapplyStep(500, 15));
        assertEquals(-1, sync.onHostStep(8, 15));
    }
}
