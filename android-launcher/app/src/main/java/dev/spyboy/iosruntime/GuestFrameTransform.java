package dev.spyboy.iosruntime;

/**
 * Maps between three spaces for the runner's guest frame:
 * screen pixels in the frame view, pixels in the rendered
 * canvas, and the runtime's 200-point square touch space.
 *
 * The runtime letterboxes the guest window at its own aspect
 * inside whatever canvas it renders, and its touch API takes
 * 200-square coordinates letterboxed the same way. So the
 * only guest fact the mapping needs is the window aspect,
 * which the rendered canvas reveals: the non-black content
 * bounds are the guest rect. All functions are pure so the
 * math is unit-testable off device.
 */
final class GuestFrameTransform {
    /** The runtime's square touch space, in points. */
    static final float SQUARE_POINTS = 200f;

    private GuestFrameTransform() {
    }

    /**
     * Bounds {left, top, right, bottom} (right/bottom
     * exclusive) of pixels that differ from the runtime's
     * opaque black letterbox fill, or null when the canvas
     * is all black. pixels are ARGB ints, row-major.
     */
    static int[] contentBounds(int[] pixels, int width, int height) {
        int left = width;
        int top = height;
        int right = -1;
        int bottom = -1;
        for (int y = 0; y < height; y++) {
            int row = y * width;
            for (int x = 0; x < width; x++) {
                int pixel = pixels[row + x];
                if ((pixel & 0x00FFFFFF) != 0) {
                    if (x < left) {
                        left = x;
                    }
                    if (x > right) {
                        right = x;
                    }
                    if (y < top) {
                        top = y;
                    }
                    if (y > bottom) {
                        bottom = y;
                    }
                }
            }
        }
        if (right < 0) {
            return null;
        }
        return new int[]{left, top, right + 1, bottom + 1};
    }

    /**
     * The display rect {left, top, width, height} for a
     * canvas of canvasW x canvasH inside a view of viewW x
     * viewH: fill the width, preserve aspect, center
     * vertically; if the height would overflow, fit the
     * height and center horizontally instead.
     */
    static float[] fitRect(float viewW, float viewH, float canvasW, float canvasH) {
        float scale = viewW / canvasW;
        float w = viewW;
        float h = canvasH * scale;
        if (h > viewH) {
            scale = viewH / canvasH;
            w = canvasW * scale;
            h = viewH;
        }
        return new float[]{(viewW - w) / 2f, (viewH - h) / 2f, w, h};
    }

    /**
     * Guest content rect inside the 200-point square for a
     * guest aspect (width/height): {left, top, width, height}
     * in square points, matching the runtime's letterbox.
     */
    static float[] squareGuestRect(float aspect) {
        float contentW;
        float contentH;
        if (aspect <= 1f) {
            contentW = SQUARE_POINTS * aspect;
            contentH = SQUARE_POINTS;
        } else {
            contentW = SQUARE_POINTS;
            contentH = SQUARE_POINTS / aspect;
        }
        return new float[]{
                (SQUARE_POINTS - contentW) / 2f,
                (SQUARE_POINTS - contentH) / 2f,
                contentW, contentH};
    }

    /**
     * Screen point (in frame-view pixels) to 200-square
     * touch coordinates. rect is the canvas display rect
     * from fitRect; guest is the guest content bounds in
     * canvas pixels from contentBounds. Points outside the
     * guest rect map outside its square rect (the runtime
     * hit-tests them away); results clamp to the square.
     */
    static float[] screenToSquare(float px, float py, float[] rect,
                                  int canvasW, int canvasH, int[] guest) {
        float canvasX = (px - rect[0]) / rect[2] * canvasW;
        float canvasY = (py - rect[1]) / rect[3] * canvasH;
        float guestW = guest[2] - guest[0];
        float guestH = guest[3] - guest[1];
        float fx = (canvasX - guest[0]) / guestW;
        float fy = (canvasY - guest[1]) / guestH;
        float[] square = squareGuestRect(guestW / guestH);
        float sx = square[0] + fx * square[2];
        float sy = square[1] + fy * square[3];
        return new float[]{clamp(sx), clamp(sy)};
    }

    /** Inverse of screenToSquare, for round-trip checks. */
    static float[] squareToScreen(float sx, float sy, float[] rect,
                                  int canvasW, int canvasH, int[] guest) {
        float guestW = guest[2] - guest[0];
        float guestH = guest[3] - guest[1];
        float[] square = squareGuestRect(guestW / guestH);
        float fx = (sx - square[0]) / square[2];
        float fy = (sy - square[1]) / square[3];
        float canvasX = guest[0] + fx * guestW;
        float canvasY = guest[1] + fy * guestH;
        return new float[]{
                rect[0] + canvasX / canvasW * rect[2],
                rect[1] + canvasY / canvasH * rect[3]};
    }

    private static float clamp(float value) {
        return Math.max(0f, Math.min(SQUARE_POINTS, value));
    }
}
