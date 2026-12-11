package dev.spyboy.iosruntime;

import java.util.ArrayList;
import java.util.Collections;
import java.util.List;

/**
 * System-gesture exclusion rects for the guest window.
 *
 * Android's Back gesture starts at the left and right screen
 * edges, the same edges iOS edge gestures start from. While a
 * guest window is on screen the runner excludes the middle
 * 200 dp of each side edge (the per-edge vertical cap Android
 * enforces) at 48 dp wide, so a guest edge swipe reaches the
 * guest instead of leaving the app. While no guest window
 * shows the exclusion list is empty and Android Back keeps
 * its edges.
 *
 * The computation is pure (no Android types) so the cap,
 * centering, density scaling, and clear-on-hide cases carry
 * a JVM probe. Rects come back as {left, top, right, bottom}
 * in view pixels.
 */
public final class GestureExclusion {

    /** Per-edge vertical cap Android enforces on exclusion rects. */
    public static final float MAX_EDGE_HEIGHT_DP = 200f;
    /** Exclusion width from each side edge. */
    public static final float EDGE_WIDTH_DP = 48f;

    private GestureExclusion() {
    }

    /**
     * Exclusion rects for a view of the given pixel size.
     * Empty when the guest is not showing or the dimensions
     * are unusable. The width clamps to half the view so the
     * two rects never overlap on a narrow window, and the
     * height clamps to the view height on a short one.
     */
    public static List<int[]> rects(int viewWidthPx, int viewHeightPx,
                                    float density, boolean guestShowing) {
        if (!guestShowing || viewWidthPx <= 0 || viewHeightPx <= 0
                || !(density > 0f)) {
            return Collections.emptyList();
        }
        int edgeHeight = Math.min(viewHeightPx,
                Math.round(MAX_EDGE_HEIGHT_DP * density));
        int edgeWidth = Math.min(viewWidthPx / 2,
                Math.round(EDGE_WIDTH_DP * density));
        if (edgeHeight <= 0 || edgeWidth <= 0) {
            return Collections.emptyList();
        }
        int top = (viewHeightPx - edgeHeight) / 2;
        int bottom = top + edgeHeight;
        List<int[]> rects = new ArrayList<>(2);
        rects.add(new int[]{0, top, edgeWidth, bottom});
        rects.add(new int[]{viewWidthPx - edgeWidth, top, viewWidthPx, bottom});
        return rects;
    }
}
