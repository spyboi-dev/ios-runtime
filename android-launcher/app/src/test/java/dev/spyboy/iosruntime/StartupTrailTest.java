package dev.spyboy.iosruntime;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertTrue;

import android.content.Context;

import org.junit.Test;
import org.junit.runner.RunWith;
import org.robolectric.RobolectricTestRunner;
import org.robolectric.RuntimeEnvironment;
import org.robolectric.annotation.Config;

@RunWith(RobolectricTestRunner.class)
@Config(sdk = 34)
public class StartupTrailTest {

    @Test
    public void emptyTrailIsNotACrash() {
        StartupTrail.PreviousLaunch p = StartupTrail.parse("");
        assertFalse(p.crashed);
        assertEquals("", p.lastStage);
        assertNull(p.signalLine);
        assertFalse(StartupTrail.parse(null).crashed);
    }

    @Test
    public void cleanLaunchIsNotACrash() {
        String trail = "process start\nbridge library loaded\ngpu query start\n"
                + "gpu query done\nnativeInit done\nproof done\nprepare done\n"
                + "home shown\nclean\n";
        StartupTrail.PreviousLaunch p = StartupTrail.parse(trail);
        assertFalse(p.crashed);
        assertEquals("home shown", p.lastStage);
        assertNull(p.signalLine);
    }

    @Test
    public void crashNamesLastStageAndSignal() {
        String trail = "process start\nbridge library loaded\ngpu query start\n"
                + "signal 11 at gpu query start\n";
        StartupTrail.PreviousLaunch p = StartupTrail.parse(trail);
        assertTrue(p.crashed);
        assertEquals("gpu query start", p.lastStage);
        assertEquals("signal 11 at gpu query start", p.signalLine);
        assertEquals("Last launch stopped at: gpu query start (signal 11 at gpu query start)",
                p.describe());
    }

    @Test
    public void crashWithoutSignalStillCounts() {
        String trail = "process start\nbridge library loaded\nnativeInit done\n";
        StartupTrail.PreviousLaunch p = StartupTrail.parse(trail);
        assertTrue(p.crashed);
        assertEquals("nativeInit done", p.lastStage);
        assertNull(p.signalLine);
    }

    @Test
    public void safeModePersistsAndSkipsGpuQuery() {
        Context context = RuntimeEnvironment.getApplication();
        assertFalse(StartupTrail.safeMode(context));
        StartupTrail.setSafeMode(context, true);
        assertTrue(StartupTrail.safeMode(context));
        // Safe mode answers from cache (empty here) without
        // running the query, and does not cache a failure.
        GpuCheck.Result r = GpuCheck.run(context, true);
        assertEquals(GpuCheck.Verdict.UNKNOWN, r.verdict);
        assertNull(GpuCheck.cached(context));
        StartupTrail.setSafeMode(context, false);
        assertFalse(StartupTrail.safeMode(context));
    }

    @Test
    public void crashedPreviousLaunchEngagesSafeModeAutomatically() {
        Context context = RuntimeEnvironment.getApplication();
        StartupTrail.setSafeMode(context, false);
        StartupTrail.PreviousLaunch crashed =
                StartupTrail.parse("process start\ngpu query start\nsignal 11 at gpu query start\n");
        assertTrue(StartupTrail.autoEngageSafeMode(context, crashed));
        assertTrue(StartupTrail.safeMode(context));
        // Already on: no re-engage.
        assertFalse(StartupTrail.autoEngageSafeMode(context, crashed));
        // Clean and first-ever launches change nothing.
        StartupTrail.setSafeMode(context, false);
        assertFalse(StartupTrail.autoEngageSafeMode(context,
                StartupTrail.parse("process start\nhome shown\nclean\n")));
        assertFalse(StartupTrail.autoEngageSafeMode(context, StartupTrail.parse("")));
        assertFalse(StartupTrail.safeMode(context));
    }

    @Test
    public void beginReadsPreviousCrashAndStartsFresh() {
        Context context = RuntimeEnvironment.getApplication();
        StartupTrail.begin(context, null);
        StartupTrail.mark(StartupTrail.STAGE_GPU_START);
        // A second begin (next process) sees the unfinished
        // trail as a crash at the gpu query stage.
        StartupTrail.PreviousLaunch p = StartupTrail.begin(context, null);
        assertTrue(p.crashed);
        assertEquals(StartupTrail.STAGE_GPU_START, p.lastStage);
        // A clean finish clears the crash for the next begin.
        StartupTrail.markHomeShown();
        StartupTrail.PreviousLaunch clean = StartupTrail.begin(context, null);
        assertFalse(clean.crashed);
    }
}
