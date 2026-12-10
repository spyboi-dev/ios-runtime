package dev.spyboy.iosruntime;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertNotNull;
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
public class GpuCheckTest {

    @Test
    public void parseReadyWithVerdictField() {
        GpuCheck.Result r = GpuCheck.parse(
                "device=Adreno 830;vulkan=1.3;d32=1;verdict=ready");
        assertEquals(GpuCheck.Verdict.READY, r.verdict);
        assertEquals("Adreno 830", r.deviceName);
        assertEquals("1.3", r.vulkanVersion);
        assertTrue(r.d32Depth);
        assertEquals("GPU ready for Metal apps", r.verdictLine());
    }

    @Test
    public void parseLimitedWithVerdictField() {
        GpuCheck.Result r = GpuCheck.parse(
                "device=Mali-G720;vulkan=1.3;d32=0;verdict=limited");
        assertEquals(GpuCheck.Verdict.LIMITED, r.verdict);
        assertFalse(r.d32Depth);
        assertEquals("GPU limited: Metal apps use CPU rendering", r.verdictLine());
    }

    @Test
    public void parseDerivesVerdictFromD32() {
        assertEquals(GpuCheck.Verdict.READY,
                GpuCheck.parse("device=X;vulkan=1.1;d32=1").verdict);
        assertEquals(GpuCheck.Verdict.LIMITED,
                GpuCheck.parse("device=X;vulkan=1.1;d32=0").verdict);
    }

    @Test
    public void parseUnknownWithoutVulkan() {
        assertEquals(GpuCheck.Verdict.UNKNOWN, GpuCheck.parse(null).verdict);
        assertEquals(GpuCheck.Verdict.UNKNOWN, GpuCheck.parse("").verdict);
        assertEquals(GpuCheck.Verdict.UNKNOWN,
                GpuCheck.parse("device=X;vulkan=none;d32=1").verdict);
        assertEquals("GPU check unavailable", GpuCheck.parse(null).verdictLine());
    }

    @Test
    public void parseToleratesWhitespaceAndExtraFields() {
        GpuCheck.Result r = GpuCheck.parse(
                " device = Adreno 750 ; vulkan = 1.3 ; d32 = true ; api=34 ");
        assertEquals(GpuCheck.Verdict.READY, r.verdict);
        assertEquals("Adreno 750", r.deviceName);
    }

    @Test
    public void runWithoutNativeLibraryIsUnknownAndCaches() {
        Context context = RuntimeEnvironment.getApplication();
        assertNull(GpuCheck.cached(context));
        GpuCheck.Result r = GpuCheck.run(context, false);
        assertEquals(GpuCheck.Verdict.UNKNOWN, r.verdict);
        GpuCheck.Result cached = GpuCheck.cached(context);
        assertNotNull(cached);
        assertEquals(GpuCheck.Verdict.UNKNOWN, cached.verdict);
        // Forced re-run still answers instead of throwing.
        assertEquals(GpuCheck.Verdict.UNKNOWN, GpuCheck.run(context, true).verdict);
    }
}
