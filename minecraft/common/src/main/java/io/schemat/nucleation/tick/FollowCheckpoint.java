package io.schemat.nucleation.tick;

import java.util.Arrays;
import java.util.HashMap;
import java.util.Map;

/**
 * Makes a checkpoint safe to restore after Auto-Follow has moved its region.
 *
 * <p>A moving region takes over the terrain in front of it, which a checkpoint saved earlier has
 * never seen: to the checkpoint those cells are air, so restoring it used to delete whatever stood
 * there. This class remembers that terrain, and on a restore it
 * <ul>
 *   <li>moves the region back to the box it had when the checkpoint was saved,
 *   <li>puts everything outside that box back as the region found it, and
 *   <li>keeps blocks that were built where the region had been. They win over the checkpoint.
 * </ul>
 *
 * <p>Coordinates are local to the region, as in {@link RegionBackend}. Not thread-safe.
 *
 * @param <S> the block state type of the host
 */
public final class FollowCheckpoint<S> {
    /** 16 MB of references if dense. A region that has taken over more loses its checkpoint. */
    static final int MAX_BLOCKS = 4_000_000;

    /** Inclusive region bounds. */
    public record Bounds(int minX, int minY, int minZ, int maxX, int maxY, int maxZ) {
        public boolean contains(int x, int y, int z) {
            return x >= minX && x <= maxX && y >= minY && y <= maxY && z >= minZ && z <= maxZ;
        }
    }

    /** The world the region lives in. */
    public interface Host<S> {
        S get(int x, int y, int z);

        /** Changes a block without neighbour updates, drops, or telling the region about it. */
        void set(int x, int y, int z, S state);

        S air();

        /** Whether a region may leave {@code state} behind when it moves on: air and fluids. */
        boolean isReplaceable(S state);

        String describe(S state);

        /** Visits every block in {@code bounds} that is not air. The visitor does not change blocks. */
        void forEachBlock(Bounds bounds, Visitor<S> visitor);
    }

    public interface Visitor<S> {
        void visit(int x, int y, int z, S state);
    }

    /** The restored tick, and the box the region has now. */
    public record Restored(long tick, Bounds bounds) {}

    private record Section(int x, int y, int z) {}

    private final Map<Section, Object[]> terrain = new HashMap<>();
    private int blocks = 0;
    private Bounds home = null;

    /** A checkpoint was saved while the region had these bounds. */
    public void saved(Bounds bounds) {
        clearTerrain();
        home = bounds;
    }

    /** There is no checkpoint any more. */
    public void forget() {
        clearTerrain();
        home = null;
    }

    private void clearTerrain() {
        terrain.clear();
        blocks = 0;
    }

    /**
     * The region has taken over a block of the world.
     *
     * @return false if there is too much to remember; the checkpoint can then no longer be
     *     restored and has been forgotten
     */
    public boolean annexed(int x, int y, int z, S state, boolean replaceable) {
        // Inside its own box the checkpoint knows better than leftover water.
        if (home == null || (replaceable && home.contains(x, y, z))) {
            return true;
        }
        if (blocks >= MAX_BLOCKS) {
            forget();
            return false;
        }
        Object[] cells = terrain.computeIfAbsent(new Section(x >> 4, y >> 4, z >> 4), k -> new Object[4096]);
        int i = index(x, y, z);
        if (cells[i] == null) {
            blocks++;
        }
        cells[i] = state;
        return true;
    }

    private static int index(int x, int y, int z) {
        return (y & 15) << 8 | (z & 15) << 4 | (x & 15);
    }

    private boolean isTerrain(int x, int y, int z) {
        Object[] cells = terrain.get(new Section(x >> 4, y >> 4, z >> 4));
        return cells != null && cells[index(x, y, z)] != null;
    }

    @SuppressWarnings("unchecked")
    private void forEachTerrain(Visitor<S> visitor) {
        terrain.forEach((s, cells) -> {
            for (int i = 0; i < cells.length; i++) {
                if (cells[i] != null) {
                    visitor.visit((s.x << 4) + (i & 15), (s.y << 4) + (i >> 8), (s.z << 4) + (i >> 4 & 15), (S) cells[i]);
                }
            }
        });
    }

    /** Whether the region has moved since its checkpoint, so that {@link #restore} is needed. */
    public boolean hasMoved(Bounds now) {
        return home != null && (blocks > 0 || !home.equals(now));
    }

    /**
     * Restores the checkpoint of a region that {@linkplain #hasMoved has moved}. The world must
     * show the region's current state. Afterwards the caller flushes the region in full, which
     * writes the checkpoint's own blocks, and restarts tick history.
     */
    public Restored restore(RegionBackend backend, long handle, Bounds now, Host<S> host) {
        Bounds target = home;

        // What stands where the region used to be was built after it left. Fluids there are not
        // worth keeping, but the engine has to know of them to replace them.
        host.forEachBlock(target, (x, y, z, state) -> {
            if (!now.contains(x, y, z)) {
                annexed(x, y, z, state, host.isReplaceable(state));
            }
        });
        if (home == null) {
            throw new IllegalStateException("The region has moved across too much terrain to go back to its checkpoint.");
        }

        if (!target.equals(now)) {
            backend.nativeSetSimBounds(handle,
                    target.minX, target.minY, target.minZ, target.maxX, target.maxY, target.maxZ);
            host.forEachBlock(target, (x, y, z, state) -> {
                if (!now.contains(x, y, z)) {
                    backend.nativeIngestHostBlockQuiet(handle, x, y, z, host.describe(state));
                }
            });
        }
        long tick = backend.nativeRestoreCheckpoint(handle);

        // From here on nothing outside the old box belongs to the region.
        int[][] left = {new int[96]};
        int[] n = {0};
        host.forEachBlock(now, (x, y, z, state) -> {
            if (!target.contains(x, y, z) && !isTerrain(x, y, z)) {
                if (n[0] + 3 > left[0].length) {
                    left[0] = Arrays.copyOf(left[0], left[0].length * 2);
                }
                left[0][n[0]++] = x;
                left[0][n[0]++] = y;
                left[0][n[0]++] = z;
            }
        });
        for (int i = 0; i < n[0]; i += 3) {
            host.set(left[0][i], left[0][i + 1], left[0][i + 2], host.air());
        }
        boolean[] merged = {false};
        forEachTerrain((x, y, z, state) -> {
            S current = host.get(x, y, z);
            if (target.contains(x, y, z)) {
                backend.nativeIngestHostBlockQuiet(handle, x, y, z, host.describe(state));
                merged[0] = true;
            } else if (!now.contains(x, y, z) && !host.isReplaceable(current)) {
                return; // The region is long gone from here, and someone has built since.
            }
            if (!state.equals(current)) {
                host.set(x, y, z, state);
            }
        });
        if (merged[0]) {
            // So that restoring it again does not remove those blocks after all.
            backend.nativeSaveCheckpoint(handle);
        }
        saved(target);
        return new Restored(tick, target);
    }
}
