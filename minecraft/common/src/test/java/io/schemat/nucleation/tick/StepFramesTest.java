package io.schemat.nucleation.tick;

import static org.junit.jupiter.api.Assertions.assertArrayEquals;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertNull;

import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import org.junit.jupiter.api.Test;

class StepFramesTest {
    /** A frame whose delta words count up from {@code first}. */
    private static byte[] frame(long ticks, long total, int blocks, int comparators, int inventories, int first) {
        int words = blocks * 4 + comparators * 4 + inventories * 6;
        ByteBuffer b = ByteBuffer.allocate(StepFrames.HEADER_BYTES + words * 4).order(ByteOrder.LITTLE_ENDIAN);
        b.putLong(0, ticks).putLong(48, total)
                .putLong(72, blocks).putLong(80, comparators).putLong(88, inventories);
        b.position(StepFrames.HEADER_BYTES);
        for (int i = 0; i < words; i++) b.putInt(first + i);
        return b.array();
    }

    @Test
    void keepsEveryDeltaInOrderPerSection() {
        byte[] merged = StepFrames.merge(frame(3, 10, 1, 1, 1, 100), frame(4, 14, 2, 0, 1, 200));
        ByteBuffer b = ByteBuffer.wrap(merged).order(ByteOrder.LITTLE_ENDIAN);
        assertEquals(7, b.getLong(0));
        assertEquals(14, b.getLong(48), "statistics come from the newer frame");
        assertEquals(3, b.getLong(72));
        assertEquals(1, b.getLong(80));
        assertEquals(2, b.getLong(88));
        int[] words = new int[(merged.length - StepFrames.HEADER_BYTES) / 4];
        for (int i = 0; i < words.length; i++) words[i] = b.getInt(StepFrames.HEADER_BYTES + i * 4);
        assertArrayEquals(new int[] {
                100, 101, 102, 103, 200, 201, 202, 203, 204, 205, 206, 207, // blocks
                104, 105, 106, 107,                                         // comparators
                108, 109, 110, 111, 112, 113, 208, 209, 210, 211, 212, 213, // inventories
        }, words);
    }

    @Test
    void concatenatesOptionalArrays() {
        assertNull(StepFrames.concat((String[]) null, null));
        assertArrayEquals(new int[] {1, 2, 3}, StepFrames.concat(new int[] {1}, new int[] {2, 3}));
        assertArrayEquals(new String[] {"a"}, StepFrames.concat(new String[] {"a"}, null));
    }
}
