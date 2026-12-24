package io.schemat.nucleation.tick;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertTrue;

import org.junit.jupiter.api.Test;

/**
 * Unit tests for {@link SpigotMapDisplaySyncer} core data structures (6-map coverage mask,
 * underground opaque-surface fast-skip, adaptive band packing, vanilla pixel math) and
 * {@link NucleationUpdater.Platform} release asset matching.
 */
final class SpigotMapDisplaySyncerTest {

    @Test
    void multiMapCoverageMaskAndUndergroundFastSkip() {
        // Simulate 6 separate 128x128 scale=0 map displays spread across a 512x512 region
        // (matching a 6-face Rubik's Cube display wall with redstone machinery in between).
        SpigotMapDisplaySyncer.ColumnSurfaceCache cache = new SpigotMapDisplaySyncer.ColumnSurfaceCache();
        cache.resizeBounds(0, 0, 31, 31); // 32x32 chunks = 512x512 blocks
        cache.resetCoverage();

        // 6 disjoint 4x4-chunk map display footprints
        int[][] mapRects = {
                {0, 0, 3, 3},
                {8, 0, 11, 3},
                {16, 0, 19, 3},
                {0, 16, 3, 19},
                {8, 16, 11, 19},
                {16, 16, 19, 19},
        };
        for (int[] r : mapRects) {
            cache.markCoverageRect(r[0], r[1], r[2], r[3]);
        }

        // Uncovered machinery chunks skip in O(1)
        assertTrue(cache.canSkipBlockDeltaFast(5 * 16 + 3, 80, 2 * 16 + 7));
        assertTrue(cache.canSkipBlockDeltaFast(25 * 16 + 1, 120, 25 * 16 + 1));

        // Covered display chunk with uninitialized column does NOT skip
        assertFalse(cache.canSkipBlockDeltaFast(1 * 16 + 4, 80, 1 * 16 + 9));

        // Warm surface column at Y=120 with opaque non-fluid color (waterDepth == 0)
        int wx = 1 * 16 + 4;
        int wz = 1 * 16 + 9;
        SpigotMapDisplaySyncer.ColumnChunkCache cc = cache.getOrCreateChunkCache(wx >> 4, wz >> 4);
        int local = ((wz & 15) << 4) | (wx & 15);
        cc.topY[local] = 120;
        cc.colorId[local] = 15; // solid orange wool/concrete
        cc.waterDepth[local] = 0;

        // Underground block changes strictly below Y=120 skip in O(1)!
        assertTrue(cache.canSkipBlockDeltaFast(wx, 119, wz));
        assertTrue(cache.canSkipBlockDeltaFast(wx, 40, wz));

        // Surface & above-surface changes do NOT skip
        assertFalse(cache.canSkipBlockDeltaFast(wx, 120, wz));
        assertFalse(cache.canSkipBlockDeltaFast(wx, 125, wz));

        // Flat color swap at Y=120 marks dirty WITHOUT heightDirty (no south-neighbor slope recompute!)
        cache.clearDirtyFlags();
        cache.onBlockDelta(wx, 120, wz, -64, 18, 18, false);
        assertTrue(cache.hasDirtyColumns());
        int word = local >>> 6;
        long bit = 1L << (local & 63);
        assertTrue((cc.dirtyBits[word] & bit) != 0L);
        assertEquals(0L, cc.heightDirtyBits[word] & bit);

        // Removing surface block at Y=120 marks NEEDS_RESCAN starting at Y=119 with heightDirty
        cache.clearDirtyFlags();
        cache.onBlockDelta(wx, 120, wz, -64, 0, 0, false);
        assertEquals(119, cc.topY[local]);
        assertTrue((cc.colorId[local] & SpigotMapDisplaySyncer.ColumnChunkCache.NEEDS_RESCAN_BIT) != 0);
        assertTrue((cc.heightDirtyBits[word] & bit) != 0L);
        // While NEEDS_RESCAN is pending, underground changes must NOT fast-skip
        assertFalse(cache.canSkipBlockDeltaFast(wx, 110, wz));
    }

    @Test
    void adaptiveBandPackerCoalescesAndSeparatesOptimalBands() {
        SpigotMapDisplaySyncer.AdaptiveBandPacker packer = new SpigotMapDisplaySyncer.AdaptiveBandPacker();
        packer.reset();
        // Two distant 2x2 patches at top-left and bottom-right should stay 2 separate bands
        for (int z = 2; z <= 3; z++) {
            for (int x = 4; x <= 5; x++) {
                packer.markPixel(x, z);
            }
        }
        for (int z = 110; z <= 111; z++) {
            for (int x = 115; x <= 116; x++) {
                packer.markPixel(x, z);
            }
        }
        int bands = packer.packBands();
        assertEquals(2, bands);
        assertEquals(4, packer.bandMinX[0]);
        assertEquals(5, packer.bandMaxX[0]);
        assertEquals(2, packer.bandMinZ[0]);
        assertEquals(3, packer.bandMaxZ[0]);
        assertEquals(115, packer.bandMinX[1]);
        assertEquals(116, packer.bandMaxX[1]);
        assertEquals(110, packer.bandMinZ[1]);
        assertEquals(111, packer.bandMaxZ[1]);
    }

    @Test
    void vanillaPixelMathOriginAndPacking() {
        assertEquals(-64, SpigotMapDisplaySyncer.MapPixelMath.mapOrigin(0, 1));
        assertEquals(-128, SpigotMapDisplaySyncer.MapPixelMath.mapOrigin(0, 2));
        // Flat non-water pixel: avgY == prevY -> brightness NORMAL (1)
        byte flat = SpigotMapDisplaySyncer.MapPixelMath.packPixelColor(15, 0, 64, 64, 1, 0, 0);
        assertEquals((byte) ((15 << 2) | 1), flat);
        // Rising slope: avgY > prevY -> brightness HIGH (2)
        byte high = SpigotMapDisplaySyncer.MapPixelMath.packPixelColor(15, 0, 70, 64, 1, 0, 0);
        assertEquals((byte) ((15 << 2) | 2), high);
        // Falling slope: avgY < prevY -> brightness LOW (0)
        byte low = SpigotMapDisplaySyncer.MapPixelMath.packPixelColor(15, 0, 58, 64, 1, 0, 0);
        assertEquals((byte) ((15 << 2) | 0), low);
    }

    @Test
    void updaterAssetMatchingAlignsWithReleaseWorkflow() {
        var fabric = NucleationUpdater.Platform.FABRIC_SERVER;
        var spigot = NucleationUpdater.Platform.SPIGOT_PLUGIN;

        assertTrue(fabric.matchesAsset("nucleation-tick-0.25.0.jar"));
        assertTrue(fabric.matchesAsset("nucleation-tick-fabric-v0.24.0.jar"));
        assertFalse(fabric.matchesAsset("nucleation-tick-spigot-0.25.0.jar"));
        assertFalse(fabric.matchesAsset("nucleation-client-0.25.0.jar"));
        assertFalse(fabric.matchesAsset("nucleation-tick-0.25.0-sources.jar"));
        assertFalse(fabric.matchesAsset("nucleation-tick-0.25.0-dev.jar"));

        assertTrue(spigot.matchesAsset("nucleation-tick-spigot-0.25.0.jar"));
        assertTrue(spigot.matchesAsset("nucleation-tick-spigot-v0.24.0.jar"));
        assertFalse(spigot.matchesAsset("nucleation-tick-0.25.0.jar"));
        assertFalse(spigot.matchesAsset("nucleation-tick-spigot-0.25.0-sources.jar"));
    }
}
