package io.schemat.nucleation.tick;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertTrue;

import org.junit.jupiter.api.Test;

final class RandomTickSchedulerTest {
    @Test
    void pauseAndZeroSpeedProduceZeroPicks() {
        RandomTickScheduler sched = new RandomTickScheduler(0.0, 0.0);
        assertEquals(0L, sched.consumeSimTickDelta(0L, true));
        assertEquals(0L, sched.consumeSimTickDelta(0L, false));
        assertEquals(0, sched.planBlockPicks(0L, 3, 4096L, false));
        assertEquals(0, sched.planBlockPicks(100L, 0, 4096L, false));
        assertEquals(0, sched.planBlockPicks(100L, 3, 0L, false));
        assertEquals(0, sched.consumePrecipTicks(0L, 3, 256L));
        assertEquals(0, sched.consumePrecipTicks(100L, 0, 256L));
    }

    @Test
    void scalesLinearlyWithSimulationTps() {
        // One full 16x16x16 section (4096 blocks) at vanilla randomTickSpeed=3 -> exactly 3 picks/simTick.
        RandomTickScheduler sched = new RandomTickScheduler(0.0, 0.0);
        // Slow-mo 2 TPS (1 sim tick every 10 server ticks) over 100 server ticks = 10 sim ticks -> 30 picks.
        long slowPicks = 0;
        long simTick = 0;
        for (int srv = 1; srv <= 100; srv++) {
            if (srv % 10 == 0) simTick++;
            long d = sched.consumeSimTickDelta(simTick, false);
            int p = sched.planBlockPicks(d, 3, 4096L, false);
            sched.consumeExecutedBlockPicks(p);
            slowPicks += p;
        }
        assertEquals(30L, slowPicks);

        // High-TPS 2000 TPS (100 sim ticks per server tick) over 10 server ticks = 1000 sim ticks -> 3000 picks.
        long fastPicks = 0;
        for (int srv = 0; srv < 10; srv++) {
            simTick += 100;
            long d = sched.consumeSimTickDelta(simTick, false);
            int p = sched.planBlockPicks(d, 3, 4096L, false);
            sched.consumeExecutedBlockPicks(p);
            fastPicks += p;
        }
        assertEquals(3000L, fastPicks);
    }

    @Test
    void partialSubChunkExactRateAndRewindSafety() {
        // 8x8x8 = 512 blocks (1/8 of a section) at speed=3 -> 0.375 picks/simTick -> 375 picks over 1000 sim ticks.
        RandomTickScheduler sched = new RandomTickScheduler(0.0, 0.0);
        long total = 0;
        for (long t = 1; t <= 1000; t++) {
            long d = sched.consumeSimTickDelta(t, false);
            int p = sched.planBlockPicks(d, 3, 512L, false);
            sched.consumeExecutedBlockPicks(p);
            total += p;
        }
        assertEquals(375L, total);

        // Rewinding back to tick 500 or explicit reset must NOT fire negative/spurious ticks.
        assertEquals(0L, sched.consumeSimTickDelta(500L, false));
        assertEquals(500L, sched.getLastSimTick());
        assertEquals(0L, sched.consumeSimTickDelta(999L, true));
        assertEquals(999L, sched.getLastSimTick());
    }

    @Test
    void weightedSectionSelectionAndExtremeTpsCaps() {
        long[] prefix = {512L, 512L + 4096L, 512L + 4096L + 1024L};
        assertEquals(0, RandomTickScheduler.pickWeightedIndex(prefix, 3, 0L));
        assertEquals(0, RandomTickScheduler.pickWeightedIndex(prefix, 3, 511L));
        assertEquals(1, RandomTickScheduler.pickWeightedIndex(prefix, 3, 512L));
        assertEquals(1, RandomTickScheduler.pickWeightedIndex(prefix, 3, 4607L));
        assertEquals(2, RandomTickScheduler.pickWeightedIndex(prefix, 3, 4608L));
        assertEquals(2, RandomTickScheduler.pickWeightedIndex(prefix, 3, 5631L));

        RandomTickScheduler sched = new RandomTickScheduler(0.0, 0.0);
        int normalCap = sched.planBlockPicks(1_000_000L, 3, 65536L, false);
        assertEquals(RandomTickScheduler.MAX_PICKS_PER_TICK, normalCap);
        sched.consumeExecutedBlockPicks(normalCap);
        assertTrue(sched.getBlockCredit() <= RandomTickScheduler.MAX_PICKS_PER_TICK * 4.0);

        int warpCap = sched.planBlockPicks(1_000_000L, 3, 65536L, true);
        assertEquals(RandomTickScheduler.MAX_PICKS_ON_WARP, warpCap);
    }
}
