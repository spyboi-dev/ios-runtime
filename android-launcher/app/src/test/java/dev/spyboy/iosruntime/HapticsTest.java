package dev.spyboy.iosruntime;

import static org.junit.Assert.assertArrayEquals;
import static org.junit.Assert.assertEquals;

import org.junit.Test;

/**
 * Probe gate for the launcher haptics helpers: capability
 * masks (one bit per supported primitive/effect id) and
 * decoding of the native request encoding, including the
 * malformed-input cases that must decode to NONE instead of
 * throwing into the frame loop.
 */
public class HapticsTest {

    @Test
    public void maskSetsOneBitPerSupportedId() {
        boolean[] primitives = {true, false, false, false, false, false, true, false};
        assertEquals((1 << 1) | (1 << 7),
                Haptics.maskOf(Haptics.PRIMITIVE_IDS, primitives));
        boolean[] effects = {true, false, true, true};
        assertEquals((1 << 0) | (1 << 2) | (1 << 5),
                Haptics.maskOf(Haptics.EFFECT_IDS, effects));
        assertEquals(0, Haptics.maskOf(Haptics.EFFECT_IDS, new boolean[0]));
    }

    @Test
    public void decodesPrimitiveAndPredefined() {
        Haptics.Request primitive = Haptics.decode(new int[]{1, 2, 500}, 3);
        assertEquals(Haptics.Request.PRIMITIVE, primitive.kind);
        assertEquals(2, primitive.id);
        assertEquals(0.5f, primitive.scale, 0.001f);

        Haptics.Request predefined = Haptics.decode(new int[]{2, 5}, 2);
        assertEquals(Haptics.Request.PREDEFINED, predefined.kind);
        assertEquals(5, predefined.id);
    }

    @Test
    public void decodesWaveformWithClamps() {
        Haptics.Request waveform =
                Haptics.decode(new int[]{3, 3, 12, 128, 70, 0, 12, 999}, 8);
        assertEquals(Haptics.Request.WAVEFORM, waveform.kind);
        assertArrayEquals(new long[]{12, 70, 12}, waveform.timings);
        assertArrayEquals(new int[]{128, 0, 255}, waveform.amplitudes);
    }

    @Test
    public void malformedDecodesToNone() {
        assertEquals(Haptics.Request.NONE, Haptics.decode(null, 0).kind);
        assertEquals(Haptics.Request.NONE, Haptics.decode(new int[]{0}, 1).kind);
        assertEquals(Haptics.Request.NONE, Haptics.decode(new int[]{1, 2}, 2).kind);
        assertEquals(Haptics.Request.NONE, Haptics.decode(new int[]{3, 3, 12, 128}, 4).kind);
        assertEquals(Haptics.Request.NONE, Haptics.decode(new int[]{9, 1, 2}, 3).kind);
        assertEquals(Haptics.Request.NONE, Haptics.decode(new int[]{1, 2, 500}, 99).kind);
    }
}
