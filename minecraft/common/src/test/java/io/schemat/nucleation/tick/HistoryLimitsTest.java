package io.schemat.nucleation.tick;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertTrue;

import org.junit.jupiter.api.Test;

class HistoryLimitsTest {
    private static int capacity(int requested, int size, int maxFrames, int maxMb) {
        return HistoryLimits.capacity(requested, size, size, size, maxFrames, maxMb);
    }

    @Test
    void ordinaryRegionsRecordAsMuchAsTheyAskFor() {
        assertEquals(512, capacity(512, 64, HistoryLimits.DEFAULT_MAX_FRAMES, HistoryLimits.DEFAULT_MAX_MEMORY_MB));
        assertEquals(1024, capacity(1024, 100, 4096, 512));
        assertEquals(200, capacity(512, 10, 200, 512));
    }

    @Test
    void keyframesOfAHugeRegionFitTheMemoryLimit() {
        for (int size : new int[] {150, 288, 500}) {
            int frames = capacity(4096, size, 0, 512);
            assertTrue(frames < 4096, size + " -> " + frames);
            // Frames f..f+n-1 need every keyframe from the one at or before f: at most this many.
            long keyframes = (HistoryLimits.KEYFRAME_INTERVAL - 2 + frames) / HistoryLimits.KEYFRAME_INTERVAL + 1;
            long bytes = keyframes * HistoryLimits.keyframeBytes(size, size, size);
            assertTrue(frames == 1 || bytes <= 512L << 20, size + ": " + bytes);
        }
    }

    @Test
    void neverAsksForZeroBecauseTheEngineReadsThatAsTheDefault() {
        assertEquals(1, capacity(512, 1000, 4096, 1));
        assertEquals(1, HistoryLimits.capacity(512, Integer.MAX_VALUE, Integer.MAX_VALUE, Integer.MAX_VALUE, 4096, 512));
        assertEquals(1, capacity(0, 10, 4096, 512));
    }

    @Test
    void zeroTurnsALimitOff() {
        assertEquals(4096, capacity(4096, 500, 0, 0));
    }
}
