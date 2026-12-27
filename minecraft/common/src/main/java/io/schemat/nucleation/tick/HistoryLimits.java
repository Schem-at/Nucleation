package io.schemat.nucleation.tick;

/**
 * Bounds what one region's tick history may use.
 *
 * <p>The engine stores a copy of the whole region every {@link #KEYFRAME_INTERVAL} ticks, so the
 * memory a recording needs depends on the size of the region far more than on its length: 512
 * ticks of a 24-million-block region would take over a gigabyte.
 */
public final class HistoryLimits {
    public static final int DEFAULT_MAX_FRAMES = 4096;
    public static final int DEFAULT_MAX_MEMORY_MB = 512;

    /** Must match {@code KEYFRAME_INTERVAL} in mc-tick-jni. */
    static final int KEYFRAME_INTERVAL = 32;
    /** Simulated margin around a region; {@code MARGIN} in mc-tick-jni. */
    private static final int MARGIN = 4;
    /** Two bytes of block state per cell, and just over half a byte of per-cell bitsets. */
    private static final long BYTES_PER_CELL = 3;
    private static final long FIXED_KEYFRAME_BYTES = 64 * 1024;

    private HistoryLimits() {}

    /** Approximate bytes in one stored copy of a region of this size. */
    static long keyframeBytes(int sizeX, int sizeY, int sizeZ) {
        double cells = ((double) sizeX + 2 * MARGIN) * ((double) sizeY + 2 * MARGIN) * ((double) sizeZ + 2 * MARGIN);
        return (long) (cells * BYTES_PER_CELL) + FIXED_KEYFRAME_BYTES;
    }

    /**
     * The number of ticks to record: {@code requested}, reduced to fit both limits. Zero or less
     * turns a limit off. At least one, because the engine reads zero as "use the default".
     */
    public static int capacity(int requested, int sizeX, int sizeY, int sizeZ, int maxFrames, int maxMemoryMb) {
        long frames = requested;
        if (maxFrames > 0) {
            frames = Math.min(frames, maxFrames);
        }
        if (maxMemoryMb > 0) {
            long keyframes = maxMemoryMb * 1024L * 1024L / keyframeBytes(sizeX, sizeY, sizeZ);
            // The oldest frame needs the keyframe before it, so n keyframes cover n - 1 intervals.
            frames = Math.min(frames, (keyframes - 1) * KEYFRAME_INTERVAL + 1);
        }
        return (int) Math.max(1, frames);
    }
}
