package io.schemat.nucleation.tick;

import java.util.concurrent.ThreadLocalRandom;

/**
 * Pure statistical scheduler for region-scaled random ticks and precipitation.
 *
 * <p>In vanilla Minecraft, each 16×16×16 chunk section (4,096 blocks) receives
 * {@code randomTickSpeed} uniform random block picks per game tick, so every
 * block independently sees {@code randomTickSpeed / 4096} random ticks per tick.
 *
 * <p>For a Nucleation region intersecting active chunk sections of clipped
 * volumes {@code V_0, ..., V_{k-1}} with total volume {@code V = sum(V_i)},
 * accumulating {@code deltaSimTicks * randomTickSpeed * (V / 4096.0)} picks and
 * choosing section {@code i} with probability {@code V_i / V} and a uniform
 * block inside {@code V_i} with probability {@code 1 / V_i} gives every block
 * in every active section an exact expected rate of
 * {@code deltaSimTicks * randomTickSpeed / 4096.0} — scaling linearly with the
 * region's actual simulation TPS (0 when paused, 1/10th at 2 TPS, 50× at
 * 1,000 TPS) while skipping empty/non-ticking sections in O(1).
 */
public final class RandomTickScheduler {
    public static final int MAX_PICKS_PER_TICK = 4096;
    public static final int MAX_PICKS_ON_WARP = 16384;
    public static final long MAX_NANOS_PER_TICK = 2_000_000L;
    public static final long MAX_NANOS_ON_WARP = 8_000_000L;
    public static final int MAX_PRECIP_PER_TICK = 16;

    private long lastSimTick = 0L;
    private double blockCredit;
    private double precipCredit;

    public RandomTickScheduler() {
        ThreadLocalRandom rng = ThreadLocalRandom.current();
        this.blockCredit = rng.nextDouble();
        this.precipCredit = rng.nextDouble();
    }

    /** Deterministic constructor for unit tests. */
    public RandomTickScheduler(double initialBlockCredit, double initialPrecipCredit) {
        this.blockCredit = initialBlockCredit;
        this.precipCredit = initialPrecipCredit;
    }

    /**
     * Reset baseline (used on initial bind, forceSync, checkpoint rewind, or
     * history scrub) so non-monotonic tick jumps never fire spurious random ticks.
     */
    public void reset(long currentSimTick) {
        this.lastSimTick = currentSimTick;
        ThreadLocalRandom rng = ThreadLocalRandom.current();
        this.blockCredit = rng.nextDouble();
        this.precipCredit = rng.nextDouble();
    }

    /**
     * Advance the tracked simulation tick and return how many forward simulation
     * ticks elapsed since the previous call. Returns 0 if paused or reset.
     */
    public long consumeSimTickDelta(long totalSimTicks, boolean resetBaseline) {
        if (resetBaseline || totalSimTicks < lastSimTick) {
            reset(totalSimTicks);
            return 0L;
        }
        long delta = totalSimTicks - lastSimTick;
        lastSimTick = totalSimTicks;
        return delta;
    }

    /**
     * Compute how many block/fluid random-tick picks to attempt on this server
     * tick for a region with {@code activeVolume} blocks inside sections where
     * {@code isRandomlyTicking() == true}.
     *
     * <p>Caller must call {@link #consumeExecutedBlockPicks(int)} with the exact
     * number of picks executed (which may be fewer than returned if the time
     * budget expired early).
     */
    public int planBlockPicks(long deltaSimTicks, int randomTickSpeed, long activeVolume, boolean warpBurst) {
        if (deltaSimTicks <= 0L || randomTickSpeed <= 0 || activeVolume <= 0L) {
            if (activeVolume <= 0L) {
                blockCredit = Math.min(blockCredit, 0.999999);
            }
            return 0;
        }
        double expected = (double) deltaSimTicks * (double) randomTickSpeed * ((double) activeVolume / 4096.0);
        int cap = warpBurst ? MAX_PICKS_ON_WARP : MAX_PICKS_PER_TICK;
        blockCredit = Math.min(blockCredit + expected, cap * 4.0);
        int picks = (int) Math.floor(blockCredit);
        return Math.min(picks, cap);
    }

    public void consumeExecutedBlockPicks(int executed) {
        if (executed > 0) {
            blockCredit = Math.max(0.0, blockCredit - executed);
        }
    }

    /**
     * Compute how many precipitation ticks ({@code tickPrecipitation}) to run
     * for a region with horizontal footprint {@code areaXZ} blocks.
     * In MC 26.3, each 16×16 chunk (256 columns) rolls {@code 1/48} per
     * {@code randomTickSpeed} per game tick.
     */
    public int consumePrecipTicks(long deltaSimTicks, int randomTickSpeed, long areaXZ) {
        if (deltaSimTicks <= 0L || randomTickSpeed <= 0 || areaXZ <= 0L) {
            return 0;
        }
        double expected = (double) deltaSimTicks * (double) randomTickSpeed * ((double) areaXZ / (256.0 * 48.0));
        precipCredit = Math.min(precipCredit + expected, MAX_PRECIP_PER_TICK * 4.0);
        int count = Math.min((int) Math.floor(precipCredit), MAX_PRECIP_PER_TICK);
        precipCredit = Math.max(0.0, precipCredit - count);
        return count;
    }

    /**
     * Binary search a strictly increasing prefix-sum volume array to pick the
     * section index containing uniform sample {@code sample in [0, totalVol)}.
     */
    public static int pickWeightedIndex(long[] prefixVolumes, int count, long sample) {
        int lo = 0;
        int hi = count - 1;
        while (lo < hi) {
            int mid = (lo + hi) >>> 1;
            if (sample < prefixVolumes[mid]) {
                hi = mid;
            } else {
                lo = mid + 1;
            }
        }
        return lo;
    }

    public long getLastSimTick() {
        return lastSimTick;
    }

    public double getBlockCredit() {
        return blockCredit;
    }
}
