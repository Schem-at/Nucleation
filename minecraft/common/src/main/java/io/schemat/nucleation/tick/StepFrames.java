package io.schemat.nucleation.tick;

import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.util.Arrays;

/**
 * Combines step frames that the simulation thread produced faster than the server thread
 * consumed them. Deltas leave the engine once, so dropping a frame would leave stale blocks
 * in the world until something else changed them.
 */
public final class StepFrames {
    /** Twelve little-endian longs: seven statistics, two palette sizes, three delta counts. */
    public static final int HEADER_BYTES = 96;
    private static final int TICKS_RUN = 0;
    private static final int BLOCKS = 72;
    private static final int COMPARATORS = 80;
    private static final int INVENTORIES = 88;

    private StepFrames() {}

    /** Returns one frame with the deltas of {@code older} followed by those of {@code newer}. */
    public static byte[] merge(byte[] older, byte[] newer) {
        ByteBuffer a = ByteBuffer.wrap(older).order(ByteOrder.LITTLE_ENDIAN);
        ByteBuffer b = ByteBuffer.wrap(newer).order(ByteOrder.LITTLE_ENDIAN);
        int[] entryBytes = {16, 16, 24};
        int[] countAt = {BLOCKS, COMPARATORS, INVENTORIES};
        ByteBuffer out = ByteBuffer
                .allocate(Math.addExact(older.length, newer.length - HEADER_BYTES))
                .order(ByteOrder.LITTLE_ENDIAN);
        out.put(newer, 0, HEADER_BYTES);
        out.putLong(TICKS_RUN, a.getLong(TICKS_RUN) + b.getLong(TICKS_RUN));
        int posA = HEADER_BYTES;
        int posB = HEADER_BYTES;
        for (int i = 0; i < countAt.length; i++) {
            int lenA = Math.toIntExact(a.getLong(countAt[i]) * entryBytes[i]);
            int lenB = Math.toIntExact(b.getLong(countAt[i]) * entryBytes[i]);
            out.put(older, posA, lenA).put(newer, posB, lenB);
            posA += lenA;
            posB += lenB;
            out.putLong(countAt[i], a.getLong(countAt[i]) + b.getLong(countAt[i]));
        }
        return out.array();
    }

    /** Concatenates two optional arrays, keeping {@code null} when both are absent. */
    public static String[] concat(String[] older, String[] newer) {
        if (older == null) return newer;
        if (newer == null) return older;
        String[] out = Arrays.copyOf(older, older.length + newer.length);
        System.arraycopy(newer, 0, out, older.length, newer.length);
        return out;
    }

    /** Concatenates two optional arrays, keeping {@code null} when both are absent. */
    public static int[] concat(int[] older, int[] newer) {
        if (older == null) return newer;
        if (newer == null) return older;
        int[] out = Arrays.copyOf(older, older.length + newer.length);
        System.arraycopy(newer, 0, out, older.length, newer.length);
        return out;
    }
}
