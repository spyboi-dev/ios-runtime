package dev.spyboy.iosruntime;

import static org.junit.Assert.assertArrayEquals;
import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertTrue;

import org.junit.Test;

import java.util.List;

/**
 * Probe gate for the guest-window gesture exclusions: the
 * 200 dp per-edge cap, vertical centering, density scaling,
 * the half-width clamp, and the clear cases (guest hidden,
 * degenerate size). The immersive wiring around these rects
 * is device-verified; the geometry is pinned here.
 */
public class GestureExclusionTest {

    @Test
    public void capsAt200DpAndCentersVertically() {
        // 1080x2400 at density 2.0: 200 dp = 400 px, 48 dp = 96 px.
        List<int[]> rects = GestureExclusion.rects(1080, 2400, 2.0f, true);
        assertEquals(2, rects.size());
        assertArrayEquals(new int[]{0, 1000, 96, 1400}, rects.get(0));
        assertArrayEquals(new int[]{984, 1000, 1080, 1400}, rects.get(1));
    }

    @Test
    public void scalesWithDensity() {
        // Density 2.625 (common xxhdpi): 200 dp = 525 px,
        // 48 dp = 126 px; top = (2400 - 525) / 2 = 937.
        List<int[]> rects = GestureExclusion.rects(1080, 2400, 2.625f, true);
        assertEquals(2, rects.size());
        assertArrayEquals(new int[]{0, 937, 126, 1462}, rects.get(0));
        assertArrayEquals(new int[]{954, 937, 1080, 1462}, rects.get(1));
    }

    @Test
    public void shortViewUsesFullHeight() {
        // Height below the cap: the rect spans the whole edge.
        List<int[]> rects = GestureExclusion.rects(1080, 300, 2.0f, true);
        assertEquals(2, rects.size());
        assertArrayEquals(new int[]{0, 0, 96, 300}, rects.get(0));
        assertArrayEquals(new int[]{984, 0, 1080, 300}, rects.get(1));
    }

    @Test
    public void narrowViewClampsWidthToHalf() {
        // 120 px wide at density 3.0: 48 dp = 144 px would
        // overlap; each side clamps to 60 px and they meet.
        List<int[]> rects = GestureExclusion.rects(120, 2400, 3.0f, true);
        assertEquals(2, rects.size());
        assertArrayEquals(new int[]{0, 900, 60, 1500}, rects.get(0));
        assertArrayEquals(new int[]{60, 900, 120, 1500}, rects.get(1));
    }

    @Test
    public void emptyWhenGuestNotShowing() {
        assertTrue(GestureExclusion.rects(1080, 2400, 2.0f, false).isEmpty());
    }

    @Test
    public void emptyOnDegenerateDimensions() {
        assertTrue(GestureExclusion.rects(0, 2400, 2.0f, true).isEmpty());
        assertTrue(GestureExclusion.rects(1080, 0, 2.0f, true).isEmpty());
        assertTrue(GestureExclusion.rects(-1, -1, 2.0f, true).isEmpty());
        assertTrue(GestureExclusion.rects(1080, 2400, 0f, true).isEmpty());
        assertTrue(GestureExclusion.rects(1080, 2400, Float.NaN, true).isEmpty());
    }

    @Test
    public void rectsStayInsideTheView() {
        List<int[]> rects = GestureExclusion.rects(999, 1777, 1.75f, true);
        assertEquals(2, rects.size());
        for (int[] r : rects) {
            assertTrue(r[0] >= 0 && r[1] >= 0);
            assertTrue(r[2] <= 999 && r[3] <= 1777);
            assertTrue(r[2] > r[0] && r[3] > r[1]);
        }
        // Left rect hugs the left edge, right rect the right.
        assertEquals(0, rects.get(0)[0]);
        assertEquals(999, rects.get(1)[2]);
    }
}
