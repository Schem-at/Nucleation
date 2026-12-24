package io.schemat.nucleation.tick;

import it.unimi.dsi.fastutil.longs.Long2IntOpenHashMap;
import it.unimi.dsi.fastutil.longs.Long2ObjectOpenHashMap;
import it.unimi.dsi.fastutil.longs.LongIterator;
import it.unimi.dsi.fastutil.longs.LongOpenHashSet;
import java.io.IOException;
import java.nio.file.DirectoryStream;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.HashSet;
import java.util.IdentityHashMap;
import java.util.List;
import java.util.Map;
import java.util.Optional;
import java.util.Set;
import java.util.UUID;
import net.minecraft.core.BlockPos;
import net.minecraft.core.Direction;
import net.minecraft.core.component.DataComponents;
import net.minecraft.network.protocol.game.ClientboundMapItemDataPacket;
import net.minecraft.resources.ResourceKey;
import net.minecraft.server.level.ServerChunkCache;
import net.minecraft.server.level.ServerLevel;
import net.minecraft.server.level.ServerPlayer;
import net.minecraft.server.level.TicketType;
import net.minecraft.world.entity.decoration.ItemFrame;
import net.minecraft.world.item.ItemStack;
import net.minecraft.world.level.ChunkPos;
import net.minecraft.world.level.Level;
import net.minecraft.world.level.block.Blocks;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.chunk.LevelChunk;
import net.minecraft.world.level.chunk.LevelChunkSection;
import net.minecraft.world.level.entity.EntityTypeTest;
import net.minecraft.world.level.levelgen.Heightmap;
import net.minecraft.world.level.levelgen.structure.BoundingBox;
import net.minecraft.world.level.material.FluidState;
import net.minecraft.world.level.material.MapColor;
import net.minecraft.world.level.saveddata.maps.MapId;
import net.minecraft.world.level.saveddata.maps.MapItemSavedData;
import net.minecraft.world.level.storage.LevelResource;

/**
 * High-performance O(changed surface columns) map-display propagator for
 * Nucleation regions with 100% vanilla MC 26.3 {@code MapItem.update()} parity.
 *
 * <p>Key optimizations:
 * <ul>
 *   <li><b>Incremental per-column surface cache</b> (chunk-tiled {@code topY},
 *       {@code colorId}, {@code waterDepth}): interior block changes beneath an
 *       opaque surface skip in O(1); surface replacements and new blocks above
 *       update in O(1) with zero chunk reads; surface removals scan downward
 *       starting at {@code wy - 1} (never from glass ceilings at {@code Y=166}),
 *       skipping empty {@link LevelChunkSection}s in O(1) and reading sections
 *       directly with cached {@link LevelChunk}s.</li>
 *   <li><b>Height-change tracking</b>: flat color swaps at constant {@code topY}
 *       skip unnecessary south-neighbor slope recomputations.</li>
 *   <li><b>Zero-allocation {@code int[64]} voting histogram</b> for {@code scale >= 1}
 *       preserving exact vanilla {@code LinkedHashMultiset} first-appearance
 *       tie-breaking and integer water-depth division.</li>
 *   <li><b>Adaptive multi-band {@link ClientboundMapItemDataPacket} packing</b>:
 *       merges dirty horizontal bands only when merging reduces total wire bytes
 *       (accounting for per-packet header overhead), eliminating duplicate
 *       vanilla {@code HoldingPlayer} full-rect resends while keeping disk
 *       persistence and initial player sync intact.</li>
 *   <li><b>Fully-managed map registry</b>: allows {@code MapItemUpdateMixin} to
 *       skip redundant vanilla 20 Hz held-map/Carpet-bot rescans for maps whose
 *       entire footprint is actively maintained by a Nucleation region.</li>
 * </ul>
 */
public final class MapDisplaySyncer {
    static final int MAP_SIZE = 128;
    private static final int RESCAN_INTERVAL_TICKS = 100;

    /**
     * Hard safety cap on the number of map-display chunks pinned in memory per
     * {@link MapDisplaySyncer} via {@link MapTicketHolder#MAP_DISPLAY_TICKET}.
     * Covers multi-display contraptions such as Rubik's Cube's 6×(128×128)
     * displays (384 interior + 48 north-border = 432 chunks) and Secret Santa's
     * 256×256 display (256 + 16 = 272 chunks) while bounding RAM on giant maps.
     */
    static final int MAX_TICKETED_CHUNKS = 512;

    /**
     * Lazy holder for our MC 26.3 load-only {@link TicketType}:
     * {@code NO_TIMEOUT} + {@code FLAG_LOADING} keeps chunks at
     * {@code FullChunkStatus.FULL} (ticket level 33 at radius 0) for O(1)
     * {@code ServerChunkCache.getChunkNow()} hits with zero block/entity/random
     * ticking, zero dimension keep-alive, and zero disk persistence
     * ({@code persist() == false}). Isolated in a holder class so unit tests can
     * exercise {@link MapDisplaySyncer} without bootstrapping MC registries.
     */
    private static final class MapTicketHolder {
        static final TicketType MAP_DISPLAY_TICKET =
                new TicketType(TicketType.NO_TIMEOUT, TicketType.FLAG_LOADING);
    }

    // Global per-ServerLevel ref-counted ticket ledgers so multiple regions
    // overlapping the same map chunks safely share tickets without premature
    // removal on a single region's unbind.
    private static final Map<ServerLevel, SharedTicketLedger> LEVEL_TICKET_LEDGERS =
            new IdentityHashMap<>();

    // Global ref-counted registry of maps whose entire 128x128 world footprint
    // is actively managed by at least one live Nucleation region.
    private static final Map<MapItemSavedData, Integer> MANAGED_MAP_REFCOUNTS = new IdentityHashMap<>();
    private static volatile boolean hasAnyManagedMaps = false;

    static long packChunkPos(int cx, int cz) {
        return ((long) cx & 0xFFFFFFFFL) | (((long) cz & 0xFFFFFFFFL) << 32);
    }

    static int unpackChunkX(long packed) {
        return (int) packed;
    }

    static int unpackChunkZ(long packed) {
        return (int) (packed >>> 32);
    }

    record MapFootprint(int originX, int originZ, int step) {}

    interface ChunkTicketOps {
        void addTicket(int cx, int cz);
        void removeTicket(int cx, int cz);
    }

    /**
     * Ref-counted per-level chunk ticket ledger mediating between one or more
     * {@link MapDisplaySyncer} instances and MC 26.3's {@code TicketStorage}
     * (which deduplicates identical {@code (TicketType, level)} entries rather
     * than ref-counting them).
     */
    static final class SharedTicketLedger {
        private final ChunkTicketOps ops;
        private final Long2IntOpenHashMap refCounts = new Long2IntOpenHashMap();

        SharedTicketLedger(ChunkTicketOps ops) {
            this.ops = ops;
            this.refCounts.defaultReturnValue(0);
        }

        void sync(LongOpenHashSet held, LongOpenHashSet desired) {
            if (!held.isEmpty()) {
                LongIterator it = held.iterator();
                while (it.hasNext()) {
                    long packed = it.nextLong();
                    if (desired == null || !desired.contains(packed)) {
                        it.remove();
                        decrement(packed);
                    }
                }
            }
            if (desired != null && !desired.isEmpty()) {
                LongIterator it = desired.iterator();
                while (it.hasNext()) {
                    long packed = it.nextLong();
                    if (held.add(packed)) {
                        increment(packed);
                    }
                }
            }
        }

        void releaseAll(LongOpenHashSet held) {
            if (held.isEmpty()) {
                return;
            }
            LongIterator it = held.iterator();
            while (it.hasNext()) {
                decrement(it.nextLong());
            }
            held.clear();
        }

        private void increment(long packed) {
            int prev = refCounts.get(packed);
            refCounts.put(packed, prev + 1);
            if (prev == 0) {
                ops.addTicket(unpackChunkX(packed), unpackChunkZ(packed));
            }
        }

        private void decrement(long packed) {
            int prev = refCounts.get(packed);
            if (prev <= 1) {
                if (prev == 1) {
                    refCounts.remove(packed);
                    ops.removeTicket(unpackChunkX(packed), unpackChunkZ(packed));
                }
            } else {
                refCounts.put(packed, prev - 1);
            }
        }

        boolean isEmpty() {
            return refCounts.isEmpty();
        }

        int activeChunkCount() {
            return refCounts.size();
        }
    }

    /**
     * Computes the exact set of chunk keys ({@link #packChunkPos}) covered by
     * {@code maps} intersecting {@code [boxMinX..boxMaxX] x [boxMinZ..boxMaxZ]},
     * capped at {@code maxChunks}.
     *
     * <p>Two-pass priority ensures that when a huge multi-map footprint exceeds
     * {@code maxChunks}, active interior display chunks (plus the south pixel row
     * affected by height changes) are pinned before 1-row north slope-shading
     * border chunks.
     */
    static LongOpenHashSet computeMapCoveredChunks(
            int boxMinX,
            int boxMinZ,
            int boxMaxX,
            int boxMaxZ,
            List<MapFootprint> maps,
            int maxChunks
    ) {
        LongOpenHashSet chunks = new LongOpenHashSet();
        if (maps == null || maps.isEmpty() || maxChunks <= 0
                || boxMinX > boxMaxX || boxMinZ > boxMaxZ) {
            return chunks;
        }

        // Pass 1: interior display chunks overlapping the region box (+ 1 south pixel row
        // affected when surface height at boxMaxZ changes).
        for (int i = 0, n = maps.size(); i < n && chunks.size() < maxChunks; i++) {
            MapFootprint m = maps.get(i);
            int step = m.step();
            int ox = m.originX();
            int oz = m.originZ();
            int mapMaxX = ox + MAP_SIZE * step - 1;
            int mapMaxZ = oz + MAP_SIZE * step - 1;
            if (mapMaxX < boxMinX || ox > boxMaxX || mapMaxZ < boxMinZ || oz > boxMaxZ) {
                continue;
            }
            int pMinX = Math.max(0, Math.floorDiv(boxMinX - ox, step));
            int pMaxX = Math.min(MAP_SIZE - 1, Math.floorDiv(boxMaxX - ox, step));
            int pMinZ = Math.max(0, Math.floorDiv(boxMinZ - oz, step));
            int pMaxZ = Math.min(MAP_SIZE - 1, Math.floorDiv(boxMaxZ - oz, step) + 1);
            int cMinX = (ox + pMinX * step) >> 4;
            int cMaxX = (ox + pMaxX * step + step - 1) >> 4;
            int cMinZ = (oz + pMinZ * step) >> 4;
            int cMaxZ = (oz + pMaxZ * step + step - 1) >> 4;
            for (int cz = cMinZ; cz <= cMaxZ && chunks.size() < maxChunks; cz++) {
                for (int cx = cMinX; cx <= cMaxX && chunks.size() < maxChunks; cx++) {
                    chunks.add(packChunkPos(cx, cz));
                }
            }
        }

        // Pass 2: 1-row north slope-shading border chunks (pMinZ - 1).
        for (int i = 0, n = maps.size(); i < n && chunks.size() < maxChunks; i++) {
            MapFootprint m = maps.get(i);
            int step = m.step();
            int ox = m.originX();
            int oz = m.originZ();
            int mapMaxX = ox + MAP_SIZE * step - 1;
            int mapMaxZ = oz + MAP_SIZE * step - 1;
            if (mapMaxX < boxMinX || ox > boxMaxX || mapMaxZ < boxMinZ || oz > boxMaxZ) {
                continue;
            }
            int pMinX = Math.max(0, Math.floorDiv(boxMinX - ox, step));
            int pMaxX = Math.min(MAP_SIZE - 1, Math.floorDiv(boxMaxX - ox, step));
            int northPz = Math.max(0, Math.floorDiv(boxMinZ - oz, step)) - 1;
            int cMinX = (ox + pMinX * step) >> 4;
            int cMaxX = (ox + pMaxX * step + step - 1) >> 4;
            int wz0 = oz + northPz * step;
            int cMinZ = wz0 >> 4;
            int cMaxZ = (wz0 + step - 1) >> 4;
            for (int cz = cMinZ; cz <= cMaxZ && chunks.size() < maxChunks; cz++) {
                for (int cx = cMinX; cx <= cMaxX && chunks.size() < maxChunks; cx++) {
                    long key = packChunkPos(cx, cz);
                    if (!chunks.contains(key)) {
                        chunks.add(key);
                        if (chunks.size() >= maxChunks) {
                            break;
                        }
                    }
                }
            }
        }
        return chunks;
    }

    public static boolean isFullyManagedMap(MapItemSavedData data) {
        if (!hasAnyManagedMaps || data == null) {
            return false;
        }
        synchronized (MANAGED_MAP_REFCOUNTS) {
            return MANAGED_MAP_REFCOUNTS.containsKey(data);
        }
    }

    private static final class TrackedMap {
        final MapId mapId;
        final MapItemSavedData data;
        final int step;
        final int originX;
        final int originZ;
        final Set<UUID> syncedPlayers = new HashSet<>(4);
        boolean initialSyncDone = false;

        TrackedMap(MapId mapId, MapItemSavedData data, int step, int originX, int originZ) {
            this.mapId = mapId;
            this.data = data;
            this.step = step;
            this.originX = originX;
            this.originZ = originZ;
        }

        int maxX() {
            return originX + MAP_SIZE * step - 1;
        }

        int maxZ() {
            return originZ + MAP_SIZE * step - 1;
        }
    }

    // -------------------------------------------------------------------------
    // Pure vanilla MC 26.3 MapItem.update() math (package-private for tests)
    // -------------------------------------------------------------------------
    static final class MapPixelMath {
        static final int WATER_COLOR_ID = 12;      // MapColor.WATER.id
        static final int STONE_COLOR_ID = 11;      // MapColor.STONE.id (BEDROCK)
        static final int DIRT_COLOR_ID = 10;       // MapColor.DIRT.id
        static final int MAX_MAP_COLORS = 64;      // MapColor.MATERIAL_COLORS.length

        static final int BRIGHTNESS_LOW = 0;       // MapColor.Brightness.LOW.id
        static final int BRIGHTNESS_NORMAL = 1;    // MapColor.Brightness.NORMAL.id
        static final int BRIGHTNESS_HIGH = 2;      // MapColor.Brightness.HIGH.id

        private MapPixelMath() {}

        /** Exact vanilla MC 26.3 map world origin: {@code (center / step - 64) * step}. */
        static int mapOrigin(int center, int step) {
            return (center / step - 64) * step;
        }

        /**
         * Picks the winning color ID from a zero-allocation {@code int[64]}
         * histogram while resetting touched entries to 0.
         * Preserves exact vanilla {@code LinkedHashMultiset} +
         * {@code Multisets.copyHighestCountFirst} first-appearance tie-breaking.
         */
        static int pickDominantColor(int[] colorCounts, int[] touchedColors, int touchedCount) {
            int dominantId = 0;
            int bestCount = -1;
            for (int i = 0; i < touchedCount; i++) {
                int cid = touchedColors[i];
                int c = colorCounts[cid];
                colorCounts[cid] = 0;
                if (c > bestCount) {
                    bestCount = c;
                    dominantId = cid;
                }
            }
            return dominantId;
        }

        /**
         * Exact vanilla MC 26.3 {@code MapItem.update()} color + brightness packing.
         *
         * <p>Verified against MC 26.3 {@code MapItem.update} bytecode:
         * <ul>
         *   <li>Water uses integer division {@code waterDepthSum / (step * step)}.</li>
         *   <li>Non-water uses exact power-of-2 reciprocal {@code ySum / (double)(step * step)}
         *       and slope {@code (avgY - prevY) * 4.0 / (step + 4) + (((px + pz) & 1) - 0.5) * 0.4}.</li>
         * </ul>
         */
        static byte packPixelColor(
                int dominantColorId,
                int waterDepthSum,
                int ySum,
                int prevYSum,
                int step,
                int px,
                int pz
        ) {
            int area = step * step;
            int ditherBit = (px + pz) & 1;
            int brightnessId;
            if (dominantColorId == WATER_COLOR_ID) {
                int avgWaterDepth = waterDepthSum / area;
                double d = (double) avgWaterDepth * 0.1 + (double) ditherBit * 0.2;
                if (d < 0.5) {
                    brightnessId = BRIGHTNESS_HIGH;
                } else if (d > 0.9) {
                    brightnessId = BRIGHTNESS_LOW;
                } else {
                    brightnessId = BRIGHTNESS_NORMAL;
                }
            } else {
                double invArea = 1.0 / (double) area;
                double avgY = (double) ySum * invArea;
                double prevY = (double) prevYSum * invArea;
                double d = (avgY - prevY) * 4.0 / (double) (step + 4)
                        + ((double) ditherBit - 0.5) * 0.4;
                if (d > 0.6) {
                    brightnessId = BRIGHTNESS_HIGH;
                } else if (d < -0.6) {
                    brightnessId = BRIGHTNESS_LOW;
                } else {
                    brightnessId = BRIGHTNESS_NORMAL;
                }
            }
            return (byte) ((dominantColorId << 2) | brightnessId);
        }

        /** Exact vanilla MC 26.3 ceiling dimension (Nether) pixel hash. */
        static byte computeCeilingPixel(int baseX, int baseZ) {
            int h = baseX + baseZ * 231871;
            h = h * h * 31287121 + h * 11;
            int dominantId = ((h >> 20) & 1) == 0 ? DIRT_COLOR_ID : STONE_COLOR_ID;
            // avgY == prevY == 100.0 -> d = +/- 0.2 -> NORMAL brightness.
            return (byte) ((dominantId << 2) | BRIGHTNESS_NORMAL);
        }
    }

    // -------------------------------------------------------------------------
    // Zero-allocation adaptive multi-band MapPatch packer (package-private for tests)
    // -------------------------------------------------------------------------
    static final class AdaptiveBandPacker {
        static final int PACKET_OVERHEAD_BYTES = 24;
        static final int MAX_PATCHES_PER_TICK = 10;

        private final int[] rowStamp = new int[MAP_SIZE];
        private final int[] rowMinX = new int[MAP_SIZE];
        private final int[] rowMaxX = new int[MAP_SIZE];
        private int stamp = 0;
        private int minDirtyRow = MAP_SIZE;
        private int maxDirtyRow = -1;

        final int[] bandMinX = new int[MAP_SIZE];
        final int[] bandMaxX = new int[MAP_SIZE];
        final int[] bandMinZ = new int[MAP_SIZE];
        final int[] bandMaxZ = new int[MAP_SIZE];

        void reset() {
            stamp++;
            if (stamp == Integer.MAX_VALUE) {
                Arrays.fill(rowStamp, 0);
                stamp = 1;
            }
            minDirtyRow = MAP_SIZE;
            maxDirtyRow = -1;
        }

        void markPixel(int px, int pz) {
            if (rowStamp[pz] != stamp) {
                rowStamp[pz] = stamp;
                rowMinX[pz] = px;
                rowMaxX[pz] = px;
                if (pz < minDirtyRow) minDirtyRow = pz;
                if (pz > maxDirtyRow) maxDirtyRow = pz;
            } else {
                if (px < rowMinX[pz]) rowMinX[pz] = px;
                if (px > rowMaxX[pz]) rowMaxX[pz] = px;
            }
        }

        boolean isEmpty() {
            return minDirtyRow > maxDirtyRow;
        }

        /**
         * Packs dirty rows into at most {@link #MAX_PATCHES_PER_TICK} horizontal
         * bands minimizing {@code sum(width * height + PACKET_OVERHEAD_BYTES)}.
         *
         * @return number of bands populated in {@code bandMinX/MaxX/MinZ/MaxZ[0..count-1]}
         */
        int packBands() {
            if (minDirtyRow > maxDirtyRow) {
                return 0;
            }

            // Pass 0: collect dirty rows and immediately coalesce consecutive rows
            // with identical X spans (always saves PACKET_OVERHEAD_BYTES with 0 waste).
            int count = 0;
            int curStamp = this.stamp;
            for (int pz = minDirtyRow; pz <= maxDirtyRow; pz++) {
                if (rowStamp[pz] != curStamp) {
                    continue;
                }
                int rMinX = rowMinX[pz];
                int rMaxX = rowMaxX[pz];
                if (count > 0
                        && bandMaxZ[count - 1] == pz - 1
                        && bandMinX[count - 1] == rMinX
                        && bandMaxX[count - 1] == rMaxX) {
                    bandMaxZ[count - 1] = pz;
                } else {
                    bandMinX[count] = rMinX;
                    bandMaxX[count] = rMaxX;
                    bandMinZ[count] = pz;
                    bandMaxZ[count] = pz;
                    count++;
                }
            }

            // Pass 1: greedily merge the lowest-cost adjacent band pair while
            // merging saves total wire bytes (delta <= 0) or exceeds packet cap.
            while (count > 1) {
                int bestIdx = -1;
                int bestDelta = Integer.MAX_VALUE;
                for (int i = 0; i < count - 1; i++) {
                    int w1 = bandMaxX[i] - bandMinX[i] + 1;
                    int h1 = bandMaxZ[i] - bandMinZ[i] + 1;
                    int w2 = bandMaxX[i + 1] - bandMinX[i + 1] + 1;
                    int h2 = bandMaxZ[i + 1] - bandMinZ[i + 1] + 1;
                    int separateCost = w1 * h1 + w2 * h2 + PACKET_OVERHEAD_BYTES;

                    int mMinX = Math.min(bandMinX[i], bandMinX[i + 1]);
                    int mMaxX = Math.max(bandMaxX[i], bandMaxX[i + 1]);
                    int mH = bandMaxZ[i + 1] - bandMinZ[i] + 1;
                    int mergedCost = (mMaxX - mMinX + 1) * mH;

                    int delta = mergedCost - separateCost;
                    if (delta < bestDelta) {
                        bestDelta = delta;
                        bestIdx = i;
                    }
                }

                if (bestDelta > 0 && count <= MAX_PATCHES_PER_TICK) {
                    break;
                }

                bandMinX[bestIdx] = Math.min(bandMinX[bestIdx], bandMinX[bestIdx + 1]);
                bandMaxX[bestIdx] = Math.max(bandMaxX[bestIdx], bandMaxX[bestIdx + 1]);
                bandMaxZ[bestIdx] = bandMaxZ[bestIdx + 1];

                int tail = count - bestIdx - 2;
                if (tail > 0) {
                    System.arraycopy(bandMinX, bestIdx + 2, bandMinX, bestIdx + 1, tail);
                    System.arraycopy(bandMaxX, bestIdx + 2, bandMaxX, bestIdx + 1, tail);
                    System.arraycopy(bandMinZ, bestIdx + 2, bandMinZ, bestIdx + 1, tail);
                    System.arraycopy(bandMaxZ, bestIdx + 2, bandMaxZ, bestIdx + 1, tail);
                }
                count--;
            }

            return count;
        }
    }

    // -------------------------------------------------------------------------
    // Chunk-tiled incremental per-column surface cache (package-private for tests)
    // -------------------------------------------------------------------------
    static final class ColumnSample {
        int topY;
        int colorId;
        int waterDepth;
    }

    interface ColumnScanner {
        /**
         * Scans column {@code (wx, wz)} downward to locate the top visible
         * map surface and its water depth.
         *
         * @param startYHint starting Y when {@code useWorldSurface == false}
         * @param useWorldSurface if true, start from {@code Heightmap.WORLD_SURFACE}
         * @return {@code false} if the chunk is unloaded or empty
         */
        boolean scanColumn(int wx, int wz, int startYHint, boolean useWorldSurface, ColumnSample out);

        /** Measures vanilla water depth starting below {@code surfaceY}. */
        int measureWaterDepth(int wx, int wz, int surfaceY);
    }

    static final class ColumnChunkCache {
        static final short UNINITIALIZED_Y = Short.MIN_VALUE;
        static final short WATER_DEPTH_DIRTY = -1;
        static final int NEEDS_RESCAN_BIT = 0x80;
        static final int COLOR_MASK = 0x3F;

        final int cx;
        final int cz;
        final short[] topY = new short[256];
        final byte[] colorId = new byte[256];
        final short[] waterDepth = new short[256];

        // 256-bit dirty masks per chunk (zero HashSet/Long boxing!)
        final long[] dirtyBits = new long[4];
        final long[] heightDirtyBits = new long[4];
        int anyDirty = 0;

        ColumnChunkCache(int cx, int cz) {
            this.cx = cx;
            this.cz = cz;
            Arrays.fill(topY, UNINITIALIZED_Y);
        }

        void invalidateAll() {
            Arrays.fill(topY, UNINITIALIZED_Y);
            Arrays.fill(colorId, (byte) 0);
            Arrays.fill(waterDepth, (short) 0);
        }

        void clearDirty() {
            dirtyBits[0] = 0L;
            dirtyBits[1] = 0L;
            dirtyBits[2] = 0L;
            dirtyBits[3] = 0L;
            heightDirtyBits[0] = 0L;
            heightDirtyBits[1] = 0L;
            heightDirtyBits[2] = 0L;
            heightDirtyBits[3] = 0L;
            anyDirty = 0;
        }
    }

    static final class ColumnSurfaceCache {
        // Covers up to 256x256 chunks (4096x4096 blocks, e.g. 4 full scale=4 maps + north border)
        // in a flat O(1) array; falls back to sparse chunk map if a region is even larger.
        private static final int MAX_FLAT_CHUNK_SLOTS = 65_536;

        private int minCx = 0;
        private int minCz = 0;
        private int maxCx = -1;
        private int maxCz = -1;
        private int chunksW = 0;
        private boolean sparseFallback = false;
        private ColumnChunkCache[] chunkCaches = new ColumnChunkCache[0];
        private boolean[] chunkCovered = new boolean[0];
        private Long2ObjectOpenHashMap<ColumnChunkCache> sparseCaches = null;
        private ColumnChunkCache[] dirtyChunkList = new ColumnChunkCache[64];
        private int dirtyChunkCount = 0;

        private final ColumnSample scratchSample = new ColumnSample();

        boolean hasBounds() {
            return chunksW > 0 || sparseFallback;
        }

        boolean isChunkInBounds(int cx, int cz) {
            return hasBounds() && cx >= minCx && cx <= maxCx && cz >= minCz && cz <= maxCz;
        }

        boolean hasDirtyColumns() {
            return dirtyChunkCount > 0;
        }

        int getDirtyChunkCount() {
            return dirtyChunkCount;
        }

        ColumnChunkCache getDirtyChunk(int index) {
            return dirtyChunkList[index];
        }

        void clearDirtyFlags() {
            for (int i = 0; i < dirtyChunkCount; i++) {
                dirtyChunkList[i].clearDirty();
                dirtyChunkList[i] = null;
            }
            dirtyChunkCount = 0;
        }

        void clearAll() {
            clearDirtyFlags();
            minCx = 0;
            minCz = 0;
            maxCx = -1;
            maxCz = -1;
            chunksW = 0;
            sparseFallback = false;
            chunkCaches = new ColumnChunkCache[0];
            chunkCovered = new boolean[0];
            if (sparseCaches != null) {
                sparseCaches.clear();
                sparseCaches = null;
            }
        }

        void resetCoverage() {
            if (!sparseFallback && chunkCovered.length != chunkCaches.length) {
                chunkCovered = new boolean[chunkCaches.length];
            } else {
                Arrays.fill(chunkCovered, false);
            }
        }

        void markCoverageRect(int cMinX, int cMinZ, int cMaxX, int cMaxZ) {
            if (sparseFallback || chunksW <= 0) {
                return;
            }
            int x0 = Math.max(minCx, cMinX);
            int x1 = Math.min(maxCx, cMaxX);
            int z0 = Math.max(minCz, cMinZ);
            int z1 = Math.min(maxCz, cMaxZ);
            for (int cz = z0; cz <= z1; cz++) {
                int row = (cz - minCz) * chunksW;
                for (int cx = x0; cx <= x1; cx++) {
                    chunkCovered[row + (cx - minCx)] = true;
                }
            }
        }

        /**
         * O(1) pre-filter called before {@code getMapColor}/{@code getFluidState}:
         * returns {@code true} if {@code (wx, wy, wz)} is guaranteed unable to affect
         * any overlapping map (either outside every map's chunk coverage, or strictly
         * below an already-cached opaque non-fluid surface).
         */
        boolean canSkipBlockDeltaFast(int wx, int wy, int wz) {
            int cx = wx >> 4;
            int cz = wz >> 4;
            if (cx < minCx || cx > maxCx || cz < minCz || cz > maxCz) {
                return true;
            }
            ColumnChunkCache cc;
            if (!sparseFallback) {
                int slot = (cz - minCz) * chunksW + (cx - minCx);
                if (slot < chunkCovered.length && !chunkCovered[slot]) {
                    return true;
                }
                cc = chunkCaches[slot];
            } else {
                cc = sparseCaches != null ? sparseCaches.get(packChunkKey(cx, cz)) : null;
            }
            if (cc == null) {
                return false;
            }
            int local = ((wz & 15) << 4) | (wx & 15);
            short cachedY = cc.topY[local];
            if (cachedY == ColumnChunkCache.UNINITIALIZED_Y || wy >= cachedY) {
                return false;
            }
            // Strictly below cachedY: skip if valid opaque non-fluid surface (waterDepth == 0).
            int meta = cc.colorId[local] & 0xFF;
            return (meta & ColumnChunkCache.NEEDS_RESCAN_BIT) == 0 && cc.waterDepth[local] == 0;
        }

        private static long packChunkKey(int cx, int cz) {
            return (((long) cx) << 32) | (cz & 0xFFFFFFFFL);
        }

        private void appendDirtyChunk(ColumnChunkCache cc) {
            if (dirtyChunkCount >= dirtyChunkList.length) {
                dirtyChunkList = Arrays.copyOf(dirtyChunkList, Math.max(64, dirtyChunkList.length << 1));
            }
            dirtyChunkList[dirtyChunkCount++] = cc;
        }

        /**
         * Resizes the chunk-slot grid while preserving already-warm
         * {@link ColumnChunkCache} tiles for overlapping chunks.
         */
        void resizeBounds(int newMinCx, int newMinCz, int newMaxCx, int newMaxCz) {
            if (newMinCx > newMaxCx || newMinCz > newMaxCz) {
                clearAll();
                return;
            }
            if ((chunksW > 0 || sparseFallback)
                    && newMinCx == minCx && newMinCz == minCz
                    && newMaxCx == maxCx && newMaxCz == maxCz) {
                return;
            }

            int newW = newMaxCx - newMinCx + 1;
            int newH = newMaxCz - newMinCz + 1;
            long totalSlots = (long) newW * (long) newH;
            if (totalSlots <= 0L || totalSlots > MAX_FLAT_CHUNK_SLOTS) {
                // Sparse fallback for ultra-large footprints (> 4096x4096 blocks).
                Long2ObjectOpenHashMap<ColumnChunkCache> nextSparse = new Long2ObjectOpenHashMap<>(256);
                clearDirtyFlags();
                if (chunksW > 0) {
                    for (ColumnChunkCache cc : chunkCaches) {
                        if (cc != null && cc.cx >= newMinCx && cc.cx <= newMaxCx
                                && cc.cz >= newMinCz && cc.cz <= newMaxCz) {
                            nextSparse.put(packChunkKey(cc.cx, cc.cz), cc);
                        }
                    }
                } else if (sparseCaches != null) {
                    for (ColumnChunkCache cc : sparseCaches.values()) {
                        if (cc.cx >= newMinCx && cc.cx <= newMaxCx
                                && cc.cz >= newMinCz && cc.cz <= newMaxCz) {
                            nextSparse.put(packChunkKey(cc.cx, cc.cz), cc);
                        }
                    }
                }
                minCx = newMinCx;
                minCz = newMinCz;
                maxCx = newMaxCx;
                maxCz = newMaxCz;
                chunksW = 0;
                chunkCaches = new ColumnChunkCache[0];
                sparseFallback = true;
                sparseCaches = nextSparse;
                return;
            }

            ColumnChunkCache[] nextCaches = new ColumnChunkCache[(int) totalSlots];
            int nextDirtyCount = 0;
            if (dirtyChunkList.length < 64) {
                dirtyChunkList = new ColumnChunkCache[64];
            } else {
                Arrays.fill(dirtyChunkList, 0, dirtyChunkCount, null);
            }
            dirtyChunkCount = 0;

            if (chunksW > 0) {
                int oldH = maxCz - minCz + 1;
                for (int dz = 0; dz < oldH; dz++) {
                    int cz = minCz + dz;
                    if (cz < newMinCz || cz > newMaxCz) {
                        continue;
                    }
                    int oldRow = dz * chunksW;
                    int newRow = (cz - newMinCz) * newW;
                    for (int dx = 0; dx < chunksW; dx++) {
                        int cx = minCx + dx;
                        if (cx < newMinCx || cx > newMaxCx) {
                            continue;
                        }
                        ColumnChunkCache existing = chunkCaches[oldRow + dx];
                        if (existing != null) {
                            nextCaches[newRow + (cx - newMinCx)] = existing;
                            if (existing.anyDirty != 0) {
                                appendDirtyChunk(existing);
                                nextDirtyCount++;
                            }
                        }
                    }
                }
            } else if (sparseCaches != null) {
                for (ColumnChunkCache existing : sparseCaches.values()) {
                    if (existing.cx >= newMinCx && existing.cx <= newMaxCx
                            && existing.cz >= newMinCz && existing.cz <= newMaxCz) {
                        nextCaches[(existing.cz - newMinCz) * newW + (existing.cx - newMinCx)] = existing;
                        if (existing.anyDirty != 0) {
                            appendDirtyChunk(existing);
                            nextDirtyCount++;
                        }
                    }
                }
                sparseCaches = null;
            }

            minCx = newMinCx;
            minCz = newMinCz;
            maxCx = newMaxCx;
            maxCz = newMaxCz;
            chunksW = newW;
            sparseFallback = false;
            chunkCaches = nextCaches;
            dirtyChunkCount = nextDirtyCount;
        }

        ColumnChunkCache getChunkCacheIfPresent(int cx, int cz) {
            if (cx < minCx || cx > maxCx || cz < minCz || cz > maxCz) {
                return null;
            }
            if (!sparseFallback) {
                return chunkCaches[(cz - minCz) * chunksW + (cx - minCx)];
            }
            return sparseCaches != null ? sparseCaches.get(packChunkKey(cx, cz)) : null;
        }

        ColumnChunkCache getOrCreateChunkCache(int cx, int cz) {
            if (cx < minCx || cx > maxCx || cz < minCz || cz > maxCz) {
                return null;
            }
            if (!sparseFallback) {
                int slot = (cz - minCz) * chunksW + (cx - minCx);
                ColumnChunkCache cc = chunkCaches[slot];
                if (cc == null) {
                    cc = new ColumnChunkCache(cx, cz);
                    chunkCaches[slot] = cc;
                }
                return cc;
            }
            long key = packChunkKey(cx, cz);
            ColumnChunkCache cc = sparseCaches.get(key);
            if (cc == null) {
                cc = new ColumnChunkCache(cx, cz);
                sparseCaches.put(key, cc);
            }
            return cc;
        }

        private void markDirtyInternal(ColumnChunkCache cc, int local, boolean heightChanged) {
            int word = local >>> 6;
            long bit = 1L << (local & 63);
            if ((cc.dirtyBits[word] & bit) == 0L) {
                if (cc.anyDirty == 0) {
                    appendDirtyChunk(cc);
                }
                cc.anyDirty |= (1 << word);
                cc.dirtyBits[word] |= bit;
            }
            if (heightChanged) {
                cc.heightDirtyBits[word] |= bit;
            }
        }

        void markColumnDirty(int wx, int wz, boolean heightChanged) {
            ColumnChunkCache cc = getOrCreateChunkCache(wx >> 4, wz >> 4);
            if (cc == null) {
                return;
            }
            markDirtyInternal(cc, ((wz & 15) << 4) | (wx & 15), heightChanged);
        }

        /** Invalidates a single column (e.g. external player/WorldEdit edit) and optionally marks dirty. */
        void invalidateColumn(int wx, int wz, boolean markDirty) {
            ColumnChunkCache cc = markDirty
                    ? getOrCreateChunkCache(wx >> 4, wz >> 4)
                    : getChunkCacheIfPresent(wx >> 4, wz >> 4);
            if (cc == null) {
                return;
            }
            int local = ((wz & 15) << 4) | (wx & 15);
            cc.topY[local] = ColumnChunkCache.UNINITIALIZED_Y;
            cc.colorId[local] = 0;
            cc.waterDepth[local] = 0;
            if (markDirty) {
                markDirtyInternal(cc, local, true);
            }
        }

        /** Invalidates all cached columns intersecting {@code [minX..maxX] x [minZ..maxZ]}. */
        void invalidateBox(int minX, int minZ, int maxX, int maxZ) {
            if (!hasBounds()) {
                return;
            }
            int cMinX = Math.max(minCx, minX >> 4);
            int cMaxX = Math.min(maxCx, maxX >> 4);
            int cMinZ = Math.max(minCz, minZ >> 4);
            int cMaxZ = Math.min(maxCz, maxZ >> 4);
            for (int cz = cMinZ; cz <= cMaxZ; cz++) {
                int z0 = Math.max(0, minZ - (cz << 4));
                int z1 = Math.min(15, maxZ - (cz << 4));
                for (int cx = cMinX; cx <= cMaxX; cx++) {
                    ColumnChunkCache cc = getChunkCacheIfPresent(cx, cz);
                    if (cc == null) {
                        continue;
                    }
                    int x0 = Math.max(0, minX - (cx << 4));
                    int x1 = Math.min(15, maxX - (cx << 4));
                    if (x0 == 0 && x1 == 15 && z0 == 0 && z1 == 15) {
                        cc.invalidateAll();
                    } else {
                        for (int lz = z0; lz <= z1; lz++) {
                            int base = lz << 4;
                            for (int lx = x0; lx <= x1; lx++) {
                                int idx = base | lx;
                                cc.topY[idx] = ColumnChunkCache.UNINITIALIZED_Y;
                                cc.colorId[idx] = 0;
                                cc.waterDepth[idx] = 0;
                            }
                        }
                    }
                }
            }
        }

        /**
         * O(1) incremental surface update for a single block delta {@code (wx, wy, wz)}.
         *
         * <p>Maintains the airtight invariant:
         * <ul>
         *   <li>Valid entry ({@code topY != UNINITIALIZED_Y && (colorId & NEEDS_RESCAN_BIT) == 0}):
         *       all blocks strictly above {@code topY} have {@code MapColor.NONE}.</li>
         *   <li>Rescan-pending entry ({@code (colorId & NEEDS_RESCAN_BIT) != 0}):
         *       all blocks strictly above {@code topY} (the rescan start hint) have {@code MapColor.NONE}.</li>
         * </ul>
         */
        void onBlockDelta(
                int wx,
                int wy,
                int wz,
                int minY,
                int newRawColorId,
                int newEffectiveColorId,
                boolean newHasFluid,
                boolean newIsAir
        ) {
            ColumnChunkCache cc = getOrCreateChunkCache(wx >> 4, wz >> 4);
            if (cc == null) {
                return;
            }
            int local = ((wz & 15) << 4) | (wx & 15);
            short cachedY = cc.topY[local];

            // Case 0: never scanned yet -> defer single section-skipping scan to flush.
            if (cachedY == ColumnChunkCache.UNINITIALIZED_Y) {
                markDirtyInternal(cc, local, true);
                return;
            }

            int meta = cc.colorId[local] & 0xFF;
            boolean needsRescan = (meta & ColumnChunkCache.NEEDS_RESCAN_BIT) != 0;

            // Case 2: downward rescan already pending from hintY = cachedY.
            if (needsRescan) {
                if (wy > cachedY) {
                    if (newRawColorId != 0) {
                        // O(1) resolution: everything above cachedY was NONE, so wy is new surface!
                        cc.topY[local] = (short) wy;
                        cc.colorId[local] = (byte) newEffectiveColorId;
                        cc.waterDepth[local] = (newHasFluid && wy > minY)
                                ? ColumnChunkCache.WATER_DEPTH_DIRTY : 0;
                        markDirtyInternal(cc, local, true);
                    }
                } else if (wy == cachedY && newRawColorId == 0 && wy > minY) {
                    // Tighten downward rescan start hint by 1 block.
                    cc.topY[local] = (short) (wy - 1);
                }
                return;
            }

            // Case 1: cached entry is currently valid.
            int cachedColor = meta & ColumnChunkCache.COLOR_MASK;
            short cachedWd = cc.waterDepth[local];

            // Subcase 1a: change strictly BELOW cached surface.
            if (wy < cachedY) {
                if (cachedWd == 0) {
                    // O(1) instant skip! Interior layer below opaque surface cannot affect map.
                    return;
                }
                // Surface is fluid/waterlogged: only changes within/touching water column matter.
                if (cachedWd == ColumnChunkCache.WATER_DEPTH_DIRTY || wy >= cachedY - cachedWd - 1) {
                    cc.waterDepth[local] = ColumnChunkCache.WATER_DEPTH_DIRTY;
                    markDirtyInternal(cc, local, false);
                }
                return;
            }

            // Subcase 1b: change strictly ABOVE cached surface.
            if (wy > cachedY) {
                if (newRawColorId != 0) {
                    // O(1) instant surface update with zero chunk reads!
                    cc.topY[local] = (short) wy;
                    cc.colorId[local] = (byte) newEffectiveColorId;
                    cc.waterDepth[local] = (newHasFluid && wy > minY)
                            ? ColumnChunkCache.WATER_DEPTH_DIRTY : 0;
                    markDirtyInternal(cc, local, true);
                } else if (cachedY == minY
                        && (cachedColor == 0 || cachedColor == MapPixelMath.STONE_COLOR_ID)) {
                    // Rare pure-void <-> glass-over-void transition at minY.
                    cc.topY[local] = ColumnChunkCache.UNINITIALIZED_Y;
                    cc.colorId[local] = 0;
                    cc.waterDepth[local] = 0;
                    markDirtyInternal(cc, local, true);
                }
                // Otherwise (air/glass changed above an opaque block): O(1) instant skip!
                return;
            }

            // Subcase 1c: change AT cached surface (wy == cachedY).
            if (newRawColorId != 0) {
                short newWd;
                if (!newHasFluid || wy <= minY) {
                    newWd = 0;
                } else if (cachedWd > 0) {
                    // Surface was already fluid and water column below did not change.
                    newWd = cachedWd;
                } else {
                    newWd = ColumnChunkCache.WATER_DEPTH_DIRTY;
                }
                if (newEffectiveColorId != cachedColor || newWd != cachedWd) {
                    cc.colorId[local] = (byte) newEffectiveColorId;
                    cc.waterDepth[local] = newWd;
                    // Height did NOT change -> no need to recompute south neighbor slope!
                    markDirtyInternal(cc, local, false);
                }
                return;
            }

            // Surface block at cachedY became MapColor.NONE (air/glass/etc.).
            if (wy <= minY) {
                cc.topY[local] = ColumnChunkCache.UNINITIALIZED_Y;
                cc.colorId[local] = 0;
                cc.waterDepth[local] = 0;
            } else {
                // Schedule fast downward scan starting from wy - 1 (skipping empty sections!).
                cc.topY[local] = (short) (wy - 1);
                cc.colorId[local] = (byte) ColumnChunkCache.NEEDS_RESCAN_BIT;
                cc.waterDepth[local] = 0;
            }
            markDirtyInternal(cc, local, true);
        }

        /**
         * Ensures entry {@code local} in {@code cc} is resolved and ready for O(1) reads.
         *
         * @return {@code false} if the underlying chunk is unloaded or empty
         */
        boolean resolveEntry(ColumnChunkCache cc, int local, int wx, int wz, ColumnScanner scanner) {
            short y = cc.topY[local];
            if (y == ColumnChunkCache.UNINITIALIZED_Y) {
                if (!scanner.scanColumn(wx, wz, 0, true, scratchSample)) {
                    return false;
                }
                cc.topY[local] = (short) scratchSample.topY;
                cc.colorId[local] = (byte) scratchSample.colorId;
                cc.waterDepth[local] = (short) scratchSample.waterDepth;
                return true;
            }
            int meta = cc.colorId[local] & 0xFF;
            if ((meta & ColumnChunkCache.NEEDS_RESCAN_BIT) != 0) {
                if (!scanner.scanColumn(wx, wz, y, false, scratchSample)) {
                    return false;
                }
                cc.topY[local] = (short) scratchSample.topY;
                cc.colorId[local] = (byte) scratchSample.colorId;
                cc.waterDepth[local] = (short) scratchSample.waterDepth;
                return true;
            }
            if (cc.waterDepth[local] == ColumnChunkCache.WATER_DEPTH_DIRTY) {
                int wd = scanner.measureWaterDepth(wx, wz, y);
                if (wd < 0) {
                    return false;
                }
                cc.waterDepth[local] = (short) wd;
            }
            return true;
        }

        /**
         * Resolves a column that may fall outside {@code chunkCaches} bounds
         * (e.g. far northern border outside region).
         */
        boolean resolveOutside(int wx, int wz, ColumnScanner scanner, ColumnSample out) {
            ColumnChunkCache cc = getOrCreateChunkCache(wx >> 4, wz >> 4);
            if (cc != null) {
                int local = ((wz & 15) << 4) | (wx & 15);
                if (!resolveEntry(cc, local, wx, wz, scanner)) {
                    return false;
                }
                out.topY = cc.topY[local];
                out.colorId = cc.colorId[local] & ColumnChunkCache.COLOR_MASK;
                out.waterDepth = cc.waterDepth[local];
                return true;
            }
            return scanner.scanColumn(wx, wz, 0, true, out);
        }

        /**
         * Evaluates a single {@code scale=0} pixel using cached chunk-local arrays.
         *
         * @return {@code Integer.MIN_VALUE} if the pixel's chunk is unloaded/empty,
         *         otherwise {@code packedByte & 0xFF}.
         */
        int computePixelScale0(int wx, int wz, int px, int pz, ColumnScanner scanner) {
            int cx = wx >> 4;
            int cz = wz >> 4;
            ColumnChunkCache cc = getOrCreateChunkCache(cx, cz);
            int topY;
            int colorId;
            int waterDepth;
            if (cc != null) {
                int local = ((wz & 15) << 4) | (wx & 15);
                short y = cc.topY[local];
                int meta = cc.colorId[local] & 0xFF;
                short wd = cc.waterDepth[local];
                if (y == ColumnChunkCache.UNINITIALIZED_Y
                        || (meta & ColumnChunkCache.NEEDS_RESCAN_BIT) != 0
                        || wd == ColumnChunkCache.WATER_DEPTH_DIRTY) {
                    if (!resolveEntry(cc, local, wx, wz, scanner)) {
                        return Integer.MIN_VALUE;
                    }
                    y = cc.topY[local];
                    meta = cc.colorId[local] & 0xFF;
                    wd = cc.waterDepth[local];
                }
                topY = y;
                colorId = meta & ColumnChunkCache.COLOR_MASK;
                waterDepth = wd;
            } else {
                if (!scanner.scanColumn(wx, wz, 0, true, scratchSample)) {
                    return Integer.MIN_VALUE;
                }
                topY = scratchSample.topY;
                colorId = scratchSample.colorId;
                waterDepth = scratchSample.waterDepth;
            }

            int prevY = 0;
            if (colorId != MapPixelMath.WATER_COLOR_ID) {
                int nwz = wz - 1;
                int ncz = nwz >> 4;
                ColumnChunkCache ncc = (ncz == cz) ? cc : getOrCreateChunkCache(cx, ncz);
                if (ncc != null) {
                    int nLocal = ((nwz & 15) << 4) | (wx & 15);
                    short ny = ncc.topY[nLocal];
                    int nMeta = ncc.colorId[nLocal] & 0xFF;
                    if (ny == ColumnChunkCache.UNINITIALIZED_Y
                            || (nMeta & ColumnChunkCache.NEEDS_RESCAN_BIT) != 0) {
                        if (resolveEntry(ncc, nLocal, wx, nwz, scanner)) {
                            prevY = ncc.topY[nLocal];
                        }
                    } else {
                        prevY = ny;
                    }
                } else if (scanner.scanColumn(wx, nwz, 0, true, scratchSample)) {
                    prevY = scratchSample.topY;
                }
            }

            return MapPixelMath.packPixelColor(colorId, waterDepth, topY, prevY, 1, px, pz) & 0xFF;
        }

        /**
         * Unrolled zero-histogram fast path for {@code scale=1} ({@code 2x2} blocks/pixel,
         * the standard 256x256 animated map-art scale). Preserves 100% exact vanilla
         * {@code LinkedHashMultiset} first-appearance tie-breaking in (dx, dz) order:
         * {@code (0,0), (0,1), (1,0), (1,1)}.
         */
        private int computePixelScale1(ColumnChunkCache cc, int baseX, int baseZ, int px, int pz, ColumnScanner scanner) {
            int cx = baseX >> 4;
            int cz = baseZ >> 4;

            short[] topYs = cc.topY;
            byte[] colorIds = cc.colorId;
            short[] waterDepths = cc.waterDepth;
            int lx0 = baseX & 15;
            int lz0 = baseZ & 15;
            int i00 = (lz0 << 4) | lx0;
            int i01 = i00 + 16;
            int i10 = i00 + 1;
            int i11 = i01 + 1;

            short y00 = topYs[i00]; int m00 = colorIds[i00] & 0xFF; short w00 = waterDepths[i00];
            if (y00 == ColumnChunkCache.UNINITIALIZED_Y || (m00 & ColumnChunkCache.NEEDS_RESCAN_BIT) != 0 || w00 < 0) {
                if (!resolveEntry(cc, i00, baseX, baseZ, scanner)) return Integer.MIN_VALUE;
                y00 = topYs[i00]; m00 = colorIds[i00] & 0xFF; w00 = waterDepths[i00];
            }
            short y01 = topYs[i01]; int m01 = colorIds[i01] & 0xFF; short w01 = waterDepths[i01];
            if (y01 == ColumnChunkCache.UNINITIALIZED_Y || (m01 & ColumnChunkCache.NEEDS_RESCAN_BIT) != 0 || w01 < 0) {
                if (!resolveEntry(cc, i01, baseX, baseZ + 1, scanner)) return Integer.MIN_VALUE;
                y01 = topYs[i01]; m01 = colorIds[i01] & 0xFF; w01 = waterDepths[i01];
            }
            short y10 = topYs[i10]; int m10 = colorIds[i10] & 0xFF; short w10 = waterDepths[i10];
            if (y10 == ColumnChunkCache.UNINITIALIZED_Y || (m10 & ColumnChunkCache.NEEDS_RESCAN_BIT) != 0 || w10 < 0) {
                if (!resolveEntry(cc, i10, baseX + 1, baseZ, scanner)) return Integer.MIN_VALUE;
                y10 = topYs[i10]; m10 = colorIds[i10] & 0xFF; w10 = waterDepths[i10];
            }
            short y11 = topYs[i11]; int m11 = colorIds[i11] & 0xFF; short w11 = waterDepths[i11];
            if (y11 == ColumnChunkCache.UNINITIALIZED_Y || (m11 & ColumnChunkCache.NEEDS_RESCAN_BIT) != 0 || w11 < 0) {
                if (!resolveEntry(cc, i11, baseX + 1, baseZ + 1, scanner)) return Integer.MIN_VALUE;
                y11 = topYs[i11]; m11 = colorIds[i11] & 0xFF; w11 = waterDepths[i11];
            }

            int c0 = m00 & ColumnChunkCache.COLOR_MASK;
            int c1 = m01 & ColumnChunkCache.COLOR_MASK;
            int c2 = m10 & ColumnChunkCache.COLOR_MASK;
            int c3 = m11 & ColumnChunkCache.COLOR_MASK;

            // Exact 4-element first-appearance mode in (0,0),(0,1),(1,0),(1,1) order:
            int dominantId;
            if (c0 == c1 || c0 == c2 || c0 == c3) {
                dominantId = c0; // count(c0) >= 2 -> cannot be beaten by any later color!
            } else if (c1 == c2 || c1 == c3) {
                dominantId = c1; // count(c0) == 1, count(c1) >= 2 -> c1 wins!
            } else if (c2 == c3) {
                dominantId = c2; // count(c2) == 2 > 1 -> c2 wins!
            } else {
                dominantId = c0; // all 4 distinct (1,1,1,1) -> c0 appeared first!
            }

            int ySum = y00 + y01 + y10 + y11;
            int waterDepthSum = w00 + w01 + w10 + w11;

            int prevYSum = 0;
            if (dominantId != MapPixelMath.WATER_COLOR_ID) {
                int nBaseZ = baseZ - 2;
                int ncz = nBaseZ >> 4;
                ColumnChunkCache ncc = (ncz == cz) ? cc : getOrCreateChunkCache(cx, ncz);
                if (ncc != null) {
                    short[] nTopYs = ncc.topY;
                    byte[] nColorIds = ncc.colorId;
                    int ni00 = ((nBaseZ & 15) << 4) | lx0;
                    int ni01 = ni00 + 16;
                    int ni10 = ni00 + 1;
                    int ni11 = ni01 + 1;

                    short ny00 = nTopYs[ni00];
                    if (ny00 == ColumnChunkCache.UNINITIALIZED_Y || (nColorIds[ni00] & ColumnChunkCache.NEEDS_RESCAN_BIT) != 0) {
                        if (!resolveEntry(ncc, ni00, baseX, nBaseZ, scanner)) return MapPixelMath.packPixelColor(dominantId, waterDepthSum, ySum, 0, 2, px, pz) & 0xFF;
                        ny00 = nTopYs[ni00];
                    }
                    short ny01 = nTopYs[ni01];
                    if (ny01 == ColumnChunkCache.UNINITIALIZED_Y || (nColorIds[ni01] & ColumnChunkCache.NEEDS_RESCAN_BIT) != 0) {
                        if (!resolveEntry(ncc, ni01, baseX, nBaseZ + 1, scanner)) return MapPixelMath.packPixelColor(dominantId, waterDepthSum, ySum, 0, 2, px, pz) & 0xFF;
                        ny01 = nTopYs[ni01];
                    }
                    short ny10 = nTopYs[ni10];
                    if (ny10 == ColumnChunkCache.UNINITIALIZED_Y || (nColorIds[ni10] & ColumnChunkCache.NEEDS_RESCAN_BIT) != 0) {
                        if (!resolveEntry(ncc, ni10, baseX + 1, nBaseZ, scanner)) return MapPixelMath.packPixelColor(dominantId, waterDepthSum, ySum, 0, 2, px, pz) & 0xFF;
                        ny10 = nTopYs[ni10];
                    }
                    short ny11 = nTopYs[ni11];
                    if (ny11 == ColumnChunkCache.UNINITIALIZED_Y || (nColorIds[ni11] & ColumnChunkCache.NEEDS_RESCAN_BIT) != 0) {
                        if (!resolveEntry(ncc, ni11, baseX + 1, nBaseZ + 1, scanner)) return MapPixelMath.packPixelColor(dominantId, waterDepthSum, ySum, 0, 2, px, pz) & 0xFF;
                        ny11 = nTopYs[ni11];
                    }
                    prevYSum = ny00 + ny01 + ny10 + ny11;
                } else {
                    boolean northLoaded = true;
                    for (int dx = 0; dx < 2 && northLoaded; dx++) {
                        int wx = baseX + dx;
                        for (int dz = 0; dz < 2; dz++) {
                            if (!scanner.scanColumn(wx, nBaseZ + dz, 0, true, scratchSample)) {
                                northLoaded = false;
                                prevYSum = 0;
                                break;
                            }
                            prevYSum += scratchSample.topY;
                        }
                    }
                }
            }

            return MapPixelMath.packPixelColor(dominantId, waterDepthSum, ySum, prevYSum, 2, px, pz) & 0xFF;
        }

        /**
         * Evaluates a {@code scale 1..4} pixel ({@code step x step} columns, all
         * guaranteed within a single chunk) using cached chunk-local arrays and a
         * zero-allocation {@code int[64]} voting histogram.
         *
         * @return {@code Integer.MIN_VALUE} if the pixel's chunk is unloaded/empty,
         *         otherwise {@code packedByte & 0xFF}.
         */
        int computePixelScaled(
                int baseX,
                int baseZ,
                int step,
                int px,
                int pz,
                ColumnScanner scanner,
                int[] colorCounts,
                int[] touchedColors
        ) {
            if (step == 2 && hasBounds()) {
                ColumnChunkCache cc = getOrCreateChunkCache(baseX >> 4, baseZ >> 4);
                if (cc != null) {
                    return computePixelScale1(cc, baseX, baseZ, px, pz, scanner);
                }
            }
            int cx = baseX >> 4;
            int cz = baseZ >> 4;
            ColumnChunkCache cc = getOrCreateChunkCache(cx, cz);

            int ySum = 0;
            int waterDepthSum = 0;
            int touchedCount = 0;

            if (cc != null) {
                short[] topYs = cc.topY;
                byte[] colorIds = cc.colorId;
                short[] waterDepths = cc.waterDepth;
                int lxBase = baseX & 15;
                int lzBase = baseZ & 15;
                for (int dx = 0; dx < step; dx++) {
                    int lx = lxBase + dx;
                    int wx = baseX + dx;
                    for (int dz = 0; dz < step; dz++) {
                        int local = ((lzBase + dz) << 4) | lx;
                        short y = topYs[local];
                        int meta = colorIds[local] & 0xFF;
                        short wd = waterDepths[local];
                        if (y == ColumnChunkCache.UNINITIALIZED_Y
                                || (meta & ColumnChunkCache.NEEDS_RESCAN_BIT) != 0
                                || wd == ColumnChunkCache.WATER_DEPTH_DIRTY) {
                            if (!resolveEntry(cc, local, wx, baseZ + dz, scanner)) {
                                for (int i = 0; i < touchedCount; i++) {
                                    colorCounts[touchedColors[i]] = 0;
                                }
                                return Integer.MIN_VALUE;
                            }
                            y = topYs[local];
                            meta = colorIds[local] & 0xFF;
                            wd = waterDepths[local];
                        }
                        ySum += y;
                        waterDepthSum += wd;
                        int cid = meta & ColumnChunkCache.COLOR_MASK;
                        int cnt = colorCounts[cid];
                        if (cnt == 0) {
                            touchedColors[touchedCount++] = cid;
                        }
                        colorCounts[cid] = cnt + 1;
                    }
                }
            } else {
                for (int dx = 0; dx < step; dx++) {
                    int wx = baseX + dx;
                    for (int dz = 0; dz < step; dz++) {
                        if (!scanner.scanColumn(wx, baseZ + dz, 0, true, scratchSample)) {
                            for (int i = 0; i < touchedCount; i++) {
                                colorCounts[touchedColors[i]] = 0;
                            }
                            return Integer.MIN_VALUE;
                        }
                        ySum += scratchSample.topY;
                        waterDepthSum += scratchSample.waterDepth;
                        int cid = scratchSample.colorId;
                        int cnt = colorCounts[cid];
                        if (cnt == 0) {
                            touchedColors[touchedCount++] = cid;
                        }
                        colorCounts[cid] = cnt + 1;
                    }
                }
            }

            int dominantId = MapPixelMath.pickDominantColor(colorCounts, touchedColors, touchedCount);

            int prevYSum = 0;
            if (dominantId != MapPixelMath.WATER_COLOR_ID) {
                int nBaseZ = baseZ - step;
                int ncz = nBaseZ >> 4;
                ColumnChunkCache ncc = (ncz == cz) ? cc : getOrCreateChunkCache(cx, ncz);
                if (ncc != null) {
                    short[] nTopYs = ncc.topY;
                    byte[] nColorIds = ncc.colorId;
                    int lxBase = baseX & 15;
                    int nlzBase = nBaseZ & 15;
                    boolean northLoaded = true;
                    for (int dx = 0; dx < step && northLoaded; dx++) {
                        int lx = lxBase + dx;
                        int wx = baseX + dx;
                        for (int dz = 0; dz < step; dz++) {
                            int nLocal = ((nlzBase + dz) << 4) | lx;
                            short ny = nTopYs[nLocal];
                            int nMeta = nColorIds[nLocal] & 0xFF;
                            if (ny == ColumnChunkCache.UNINITIALIZED_Y
                                    || (nMeta & ColumnChunkCache.NEEDS_RESCAN_BIT) != 0) {
                                if (!resolveEntry(ncc, nLocal, wx, nBaseZ + dz, scanner)) {
                                    northLoaded = false;
                                    prevYSum = 0;
                                    break;
                                }
                                ny = nTopYs[nLocal];
                            }
                            prevYSum += ny;
                        }
                    }
                } else {
                    boolean northLoaded = true;
                    for (int dx = 0; dx < step && northLoaded; dx++) {
                        int wx = baseX + dx;
                        for (int dz = 0; dz < step; dz++) {
                            if (!scanner.scanColumn(wx, nBaseZ + dz, 0, true, scratchSample)) {
                                northLoaded = false;
                                prevYSum = 0;
                                break;
                            }
                            prevYSum += scratchSample.topY;
                        }
                    }
                }
            }

            return MapPixelMath.packPixelColor(dominantId, waterDepthSum, ySum, prevYSum, step, px, pz) & 0xFF;
        }
    }

    // -------------------------------------------------------------------------
    // Production LevelChunkSection-skipping scanner with chunk caching
    // -------------------------------------------------------------------------
    private final class LevelColumnScanner implements ColumnScanner {
        private ServerLevel level;
        private ServerChunkCache chunkSource;
        private int minY;
        private int maxY;
        private LevelChunk cachedChunk;
        private int cachedCx = Integer.MIN_VALUE;
        private int cachedCz = Integer.MIN_VALUE;
        private final Long2ObjectOpenHashMap<LevelChunk> scanChunkCache = new Long2ObjectOpenHashMap<>(64);

        void bind(ServerLevel level) {
            this.level = level;
            this.chunkSource = level.getChunkSource();
            this.minY = level.getMinY();
            this.maxY = level.getMaxY();
            this.cachedChunk = null;
            this.cachedCx = Integer.MIN_VALUE;
            this.cachedCz = Integer.MIN_VALUE;
            this.scanChunkCache.clear();
        }

        void unbind() {
            this.level = null;
            this.chunkSource = null;
            this.cachedChunk = null;
            this.scanChunkCache.clear();
        }

        private LevelChunk getChunk(int cx, int cz) {
            if (cx == cachedCx && cz == cachedCz) {
                return cachedChunk;
            }
            long key = packChunkPos(cx, cz);
            LevelChunk ch = scanChunkCache.get(key);
            if (ch == null) {
                ch = chunkSource.getChunkNow(cx, cz);
                if (ch == null && level != null && surfaceCache.isChunkInBounds(cx, cz)) {
                    // Fallback for chunks whose MAP_DISPLAY_TICKET async load has not yet
                    // completed or for massive maps exceeding MAX_TICKETED_CHUNKS.
                    ch = level.getChunk(cx, cz);
                }
                if (ch != null) {
                    scanChunkCache.put(key, ch);
                }
            }
            cachedChunk = ch;
            cachedCx = cx;
            cachedCz = cz;
            return ch;
        }

        @Override
        public boolean scanColumn(int wx, int wz, int startYHint, boolean useWorldSurface, ColumnSample out) {
            LevelChunk chunk = getChunk(wx >> 4, wz >> 4);
            if (chunk == null || chunk.isEmpty()) {
                return false;
            }
            int lx = wx & 15;
            int lz = wz & 15;
            int startY;
            if (useWorldSurface) {
                int hmTop = chunk.getHeight(Heightmap.Types.WORLD_SURFACE, lx, lz) + 1;
                if (hmTop <= minY) {
                    // Vanilla pure-void fallback: Blocks.BEDROCK -> MapColor.STONE at minY.
                    out.topY = minY;
                    out.colorId = MapPixelMath.STONE_COLOR_ID;
                    out.waterDepth = 0;
                    return true;
                }
                startY = hmTop - 1;
            } else {
                startY = startYHint;
            }

            if (startY > maxY) {
                startY = maxY;
            }
            if (startY < minY) {
                int hmTop = chunk.getHeight(Heightmap.Types.WORLD_SURFACE, lx, lz) + 1;
                out.topY = minY;
                out.colorId = (hmTop <= minY) ? MapPixelMath.STONE_COLOR_ID : 0;
                out.waterDepth = 0;
                return true;
            }

            LevelChunkSection[] sections = chunk.getSections();
            int startSecIdx = chunk.getSectionIndex(startY);
            if (startSecIdx >= sections.length) {
                startSecIdx = sections.length - 1;
            }
            scratchPos.set(wx, startY, wz);

            for (int secIdx = startSecIdx; secIdx >= 0; secIdx--) {
                LevelChunkSection section = sections[secIdx];
                if (section == null || section.hasOnlyAir()) {
                    continue;
                }
                int lyStart = (secIdx == startSecIdx) ? (startY & 15) : 15;
                int sectionBaseY = chunk.getSectionYFromSectionIndex(secIdx) << 4;
                for (int ly = lyStart; ly >= 0; ly--) {
                    BlockState state = section.getBlockState(lx, ly, lz);
                    if (state.isAir()) {
                        continue;
                    }
                    int rawId = state.getMapColor(level, scratchPos).id;
                    if (rawId != 0) {
                        int wy = sectionBaseY + ly;
                        FluidState fluid = state.getFluidState();
                        if (fluid.isEmpty()) {
                            out.topY = wy;
                            out.colorId = rawId;
                            out.waterDepth = 0;
                        } else {
                            scratchPos.setY(wy);
                            out.topY = wy;
                            out.colorId = effectiveSurfaceColorId(state, rawId, fluid, level, scratchPos);
                            out.waterDepth = (wy > minY)
                                    ? measureWaterDepthInChunk(chunk, sections, lx, lz, wy, minY)
                                    : 0;
                        }
                        return true;
                    }
                }
            }

            // Reached minY with all MapColor.NONE blocks: distinguish pure void vs glass-over-void.
            out.topY = minY;
            if (!useWorldSurface && chunk.getHeight(Heightmap.Types.WORLD_SURFACE, lx, lz) + 1 <= minY) {
                out.colorId = MapPixelMath.STONE_COLOR_ID;
            } else {
                out.colorId = 0;
            }
            out.waterDepth = 0;
            return true;
        }

        @Override
        public int measureWaterDepth(int wx, int wz, int surfaceY) {
            LevelChunk chunk = getChunk(wx >> 4, wz >> 4);
            if (chunk == null || chunk.isEmpty()) {
                return -1;
            }
            if (surfaceY <= minY) {
                return 0;
            }
            return measureWaterDepthInChunk(chunk, chunk.getSections(), wx & 15, wz & 15, surfaceY, minY);
        }

        private int measureWaterDepthInChunk(
                LevelChunk chunk,
                LevelChunkSection[] sections,
                int lx,
                int lz,
                int surfaceY,
                int minY
        ) {
            int fy = surfaceY - 1;
            int depth = 0;
            while (true) {
                int secIdx = chunk.getSectionIndex(fy);
                BlockState below;
                if (secIdx >= 0 && secIdx < sections.length) {
                    LevelChunkSection sec = sections[secIdx];
                    below = (sec != null && !sec.hasOnlyAir())
                            ? sec.getBlockState(lx, fy & 15, lz)
                            : Blocks.AIR.defaultBlockState();
                } else {
                    below = Blocks.AIR.defaultBlockState();
                }
                depth++;
                fy--;
                if (fy <= minY || below.getFluidState().isEmpty()) {
                    break;
                }
            }
            return depth;
        }
    }

    // -------------------------------------------------------------------------
    // MapDisplaySyncer instance state
    // -------------------------------------------------------------------------
    private BoundingBox box;
    private final List<TrackedMap> overlappingMaps = new ArrayList<>();
    private final Set<MapItemSavedData> registeredManagedMaps =
            java.util.Collections.newSetFromMap(new IdentityHashMap<>());

    // Chunk-tiled incremental surface cache covering overlapping maps + north slope border.
    private final ColumnSurfaceCache surfaceCache = new ColumnSurfaceCache();
    private final LevelColumnScanner levelScanner = new LevelColumnScanner();

    // Zero-allocation per-flush pixel deduplication stamp table (128x128 = 16,384).
    private final int[] pixelStamp = new int[MAP_SIZE * MAP_SIZE];
    private final int[] dirtyPixelBuf = new int[MAP_SIZE * MAP_SIZE];
    private int currentStamp = 0;

    // Zero-allocation voting histogram for scale >= 1 (64 MapColors max).
    private final int[] scratchColorCounts = new int[MapPixelMath.MAX_MAP_COLORS];
    private final int[] scratchTouchedColors = new int[MapPixelMath.MAX_MAP_COLORS];

    // Zero-allocation adaptive multi-band packer & scratch BlockPos.
    private final AdaptiveBandPacker bandPacker = new AdaptiveBandPacker();
    private final BlockPos.MutableBlockPos scratchPos = new BlockPos.MutableBlockPos();

    // Lightweight load-only chunk tickets held for actively overlapping map displays.
    private final LongOpenHashSet heldTicketChunks = new LongOpenHashSet();
    private ServerLevel ticketLevel = null;

    private boolean initialDiskScanDone = false;
    private long lastScanTick = -RESCAN_INTERVAL_TICKS;
    private volatile int lastPixelsUpdated = 0;
    private volatile long lastSyncNs = 0;

    MapDisplaySyncer(BoundingBox box) {
        this.box = box;
    }

    public boolean hasOverlappingMaps() {
        return !overlappingMaps.isEmpty();
    }

    public boolean hasDirtyColumns() {
        return surfaceCache.hasDirtyColumns();
    }

    public int getOverlappingMapCount() {
        return overlappingMaps.size();
    }

    public int getTicketedChunkCount() {
        return heldTicketChunks.size();
    }

    public List<Integer> getOverlappingMapIds() {
        List<Integer> ids = new ArrayList<>(overlappingMaps.size());
        for (TrackedMap tm : overlappingMaps) {
            ids.add(tm.mapId.id());
        }
        return ids;
    }

    public int getLastPixelsUpdated() {
        return lastPixelsUpdated;
    }

    public long getLastSyncNs() {
        return lastSyncNs;
    }

    /** Updates region bounds (e.g. auto-follow resize) and refreshes cache & ticket footprint. */
    public void updateBox(BoundingBox newBox) {
        updateBox(this.ticketLevel, newBox);
    }

    /** Updates region bounds with explicit {@link ServerLevel} for map chunk ticket sync. */
    public void updateBox(ServerLevel level, BoundingBox newBox) {
        this.box = newBox;
        updateCacheBoundsFromMaps();
        ServerLevel targetLevel = level != null ? level : this.ticketLevel;
        if (targetLevel != null) {
            syncMapChunkTickets(targetLevel);
        }
        refreshFullyManagedRegistrations();
    }

    /** Releases all map chunk tickets and global fully-managed map registrations on region unbind. */
    public void close() {
        close(this.ticketLevel);
    }

    /** Releases all map chunk tickets and global fully-managed map registrations on region unbind. */
    public void close(ServerLevel level) {
        ServerLevel targetLevel = this.ticketLevel != null ? this.ticketLevel : level;
        if (targetLevel != null && !heldTicketChunks.isEmpty()) {
            releaseAllMapChunkTickets(targetLevel);
        } else {
            heldTicketChunks.clear();
            this.ticketLevel = null;
        }
        if (!registeredManagedMaps.isEmpty()) {
            synchronized (MANAGED_MAP_REFCOUNTS) {
                for (MapItemSavedData d : registeredManagedMaps) {
                    Integer cur = MANAGED_MAP_REFCOUNTS.get(d);
                    if (cur != null) {
                        if (cur <= 1) {
                            MANAGED_MAP_REFCOUNTS.remove(d);
                        } else {
                            MANAGED_MAP_REFCOUNTS.put(d, cur - 1);
                        }
                    }
                }
                hasAnyManagedMaps = !MANAGED_MAP_REFCOUNTS.isEmpty();
            }
            registeredManagedMaps.clear();
        }
        overlappingMaps.clear();
        surfaceCache.clearAll();
    }

    private void syncMapChunkTickets(ServerLevel level) {
        if (level == null) {
            return;
        }
        if (ticketLevel != null && ticketLevel != level && !heldTicketChunks.isEmpty()) {
            releaseAllMapChunkTickets(ticketLevel);
        }
        if (overlappingMaps.isEmpty()) {
            if (!heldTicketChunks.isEmpty()) {
                releaseAllMapChunkTickets(level);
            }
            ticketLevel = null;
            return;
        }
        List<MapFootprint> footprints = new ArrayList<>(overlappingMaps.size());
        for (int i = 0, n = overlappingMaps.size(); i < n; i++) {
            TrackedMap tm = overlappingMaps.get(i);
            if (!tm.data.locked) {
                footprints.add(new MapFootprint(tm.originX, tm.originZ, tm.step));
            }
        }
        LongOpenHashSet desired = computeMapCoveredChunks(
                box.minX(), box.minZ(), box.maxX(), box.maxZ(),
                footprints, MAX_TICKETED_CHUNKS
        );
        synchronized (LEVEL_TICKET_LEDGERS) {
            SharedTicketLedger ledger = LEVEL_TICKET_LEDGERS.computeIfAbsent(level, lvl -> {
                ServerChunkCache cs = lvl.getChunkSource();
                return new SharedTicketLedger(new ChunkTicketOps() {
                    @Override
                    public void addTicket(int cx, int cz) {
                        cs.addTicketWithRadius(MapTicketHolder.MAP_DISPLAY_TICKET, new ChunkPos(cx, cz), 0);
                    }

                    @Override
                    public void removeTicket(int cx, int cz) {
                        cs.removeTicketWithRadius(MapTicketHolder.MAP_DISPLAY_TICKET, new ChunkPos(cx, cz), 0);
                    }
                });
            });
            ledger.sync(heldTicketChunks, desired);
            if (ledger.isEmpty()) {
                LEVEL_TICKET_LEDGERS.remove(level);
            }
        }
        ticketLevel = heldTicketChunks.isEmpty() ? null : level;
    }

    private void releaseAllMapChunkTickets(ServerLevel level) {
        if (level == null || heldTicketChunks.isEmpty()) {
            heldTicketChunks.clear();
            ticketLevel = null;
            return;
        }
        synchronized (LEVEL_TICKET_LEDGERS) {
            SharedTicketLedger ledger = LEVEL_TICKET_LEDGERS.get(level);
            if (ledger != null) {
                ledger.releaseAll(heldTicketChunks);
                if (ledger.isEmpty()) {
                    LEVEL_TICKET_LEDGERS.remove(level);
                }
            } else {
                heldTicketChunks.clear();
            }
        }
        ticketLevel = null;
    }

    /** Periodically discover loaded maps whose XZ bounds intersect this region. */
    public void maybeRefreshMaps(ServerLevel level, long serverTick) {
        if (initialDiskScanDone && serverTick - lastScanTick < RESCAN_INTERVAL_TICKS) {
            // Fast O(players) check every tick: if any player creates or switches to a new
            // map in hand that is not yet tracked, discover & populate it immediately (1 tick
            // latency instead of waiting up to 5 seconds!).
            if (!hasUntrackedHeldMap(level)) {
                return;
            }
            discoverOverlappingMaps(level, false);
            return;
        }
        lastScanTick = serverTick;
        discoverOverlappingMaps(level, !initialDiskScanDone);
        initialDiskScanDone = true;
    }

    private boolean hasUntrackedHeldMap(ServerLevel level) {
        List<ServerPlayer> players = level.players();
        for (int p = 0, pn = players.size(); p < pn; p++) {
            ServerPlayer sp = players.get(p);
            if (isUntrackedMapStack(level, sp.getMainHandItem())
                    || isUntrackedMapStack(level, sp.getOffhandItem())) {
                return true;
            }
        }
        return false;
    }

    private boolean isUntrackedMapStack(ServerLevel level, ItemStack stack) {
        if (stack.isEmpty()) {
            return false;
        }
        MapId mid = stack.get(DataComponents.MAP_ID);
        if (mid == null) {
            return false;
        }
        int rawId = mid.id();
        for (int i = 0, n = overlappingMaps.size(); i < n; i++) {
            if (overlappingMaps.get(i).mapId.id() == rawId) {
                return false;
            }
        }
        MapItemSavedData data = level.getMapData(mid);
        if (data == null || data.locked || !level.dimension().equals(data.dimension)) {
            return false;
        }
        int step = 1 << data.scale;
        int ox = MapPixelMath.mapOrigin(data.centerX, step);
        int oz = MapPixelMath.mapOrigin(data.centerZ, step);
        return ox + MAP_SIZE * step - 1 >= box.minX() && ox <= box.maxX()
                && oz + MAP_SIZE * step - 1 >= box.minZ() && oz <= box.maxZ();
    }

    public void discoverOverlappingMaps(ServerLevel level, boolean includeDiskIndex) {
        Set<Integer> candidateIds = new HashSet<>();

        // 1. Existing tracked maps stay in the candidate set.
        for (TrackedMap tm : overlappingMaps) {
            candidateIds.add(tm.mapId.id());
        }

        // 2. Scan all loaded ItemFrames in the dimension (zero chunk loading).
        List<? extends ItemFrame> frames = level.getEntities(
                EntityTypeTest.forClass(ItemFrame.class), f -> !f.getItem().isEmpty());
        for (int i = 0, n = frames.size(); i < n; i++) {
            MapId mid = frames.get(i).getItem().get(DataComponents.MAP_ID);
            if (mid != null) {
                candidateIds.add(mid.id());
            }
        }

        // 3. Scan online players' inventories for held/carried maps.
        for (ServerPlayer player : level.players()) {
            var inv = player.getInventory();
            for (int slot = 0, sz = inv.getContainerSize(); slot < sz; slot++) {
                ItemStack st = inv.getItem(slot);
                if (!st.isEmpty()) {
                    MapId mid = st.get(DataComponents.MAP_ID);
                    if (mid != null) {
                        candidateIds.add(mid.id());
                    }
                }
            }
        }

        // 4. On initial bind/force scan, inspect MC 26.x `data/minecraft/maps/<id>.dat`
        //    and legacy `data/map_<id>.dat` filenames (fast, once).
        if (includeDiskIndex && level.getServer() != null) {
            Path dataDir = level.getServer().getWorldPath(LevelResource.ROOT).resolve("data");
            Path mcMapsDir = dataDir.resolve("minecraft").resolve("maps");
            if (Files.isDirectory(mcMapsDir)) {
                try (DirectoryStream<Path> ds = Files.newDirectoryStream(mcMapsDir, "*.dat")) {
                    for (Path p : ds) {
                        String fn = p.getFileName().toString();
                        if (fn.endsWith(".dat")) {
                            String num = fn.substring(0, fn.length() - 4);
                            try {
                                candidateIds.add(Integer.parseInt(num));
                            } catch (NumberFormatException ignored) {
                            }
                        }
                    }
                } catch (IOException ignored) {
                }
            }
            if (Files.isDirectory(dataDir)) {
                try (DirectoryStream<Path> ds = Files.newDirectoryStream(dataDir, "map_*.dat")) {
                    for (Path p : ds) {
                        String fn = p.getFileName().toString();
                        if (fn.startsWith("map_") && fn.endsWith(".dat")) {
                            String num = fn.substring(4, fn.length() - 4);
                            try {
                                candidateIds.add(Integer.parseInt(num));
                            } catch (NumberFormatException ignored) {
                            }
                        }
                    }
                } catch (IOException ignored) {
                }
            }
        }

        // Preserve existing TrackedMap instances (including syncedPlayers sets) across rescans!
        Map<Integer, TrackedMap> prevById = null;
        if (!overlappingMaps.isEmpty()) {
            prevById = new java.util.HashMap<>(overlappingMaps.size() * 2);
            for (int i = 0, n = overlappingMaps.size(); i < n; i++) {
                TrackedMap prev = overlappingMaps.get(i);
                prevById.put(prev.mapId.id(), prev);
            }
        }
        Set<UUID> currentPlayerIds = null;
        List<ServerPlayer> activePlayers = level.players();
        if (!activePlayers.isEmpty()) {
            currentPlayerIds = new HashSet<>(activePlayers.size() * 2);
            for (int i = 0, n = activePlayers.size(); i < n; i++) {
                currentPlayerIds.add(activePlayers.get(i).getUUID());
            }
        }

        ResourceKey<Level> dim = level.dimension();
        overlappingMaps.clear();
        for (int rawId : candidateIds) {
            MapId id = new MapId(rawId);
            MapItemSavedData data = level.getMapData(id);
            if (data == null || data.locked || !dim.equals(data.dimension)) {
                continue;
            }
            int step = 1 << data.scale;
            int originX = MapPixelMath.mapOrigin(data.centerX, step);
            int originZ = MapPixelMath.mapOrigin(data.centerZ, step);
            int maxX = originX + MAP_SIZE * step - 1;
            int maxZ = originZ + MAP_SIZE * step - 1;
            if (maxX >= box.minX() && originX <= box.maxX()
                    && maxZ >= box.minZ() && originZ <= box.maxZ()) {
                TrackedMap existing = prevById != null ? prevById.get(rawId) : null;
                TrackedMap tm;
                if (existing != null && existing.data == data
                        && existing.step == step
                        && existing.originX == originX
                        && existing.originZ == originZ) {
                    tm = existing;
                    if (currentPlayerIds == null) {
                        tm.syncedPlayers.clear();
                    } else {
                        tm.syncedPlayers.retainAll(currentPlayerIds);
                    }
                } else {
                    tm = new TrackedMap(id, data, step, originX, originZ);
                }
                overlappingMaps.add(tm);
            }
        }

        updateCacheBoundsFromMaps();
        // Pin actively covered map-display chunks with lightweight load-only tickets BEFORE
        // initial sync so remote display chunks stay resident in memory (eliminating repeated
        // synchronous disk-load spikes when flushing deltas 150-400+ blocks from players).
        syncMapChunkTickets(level);

        // Populate any newly-discovered overlapping map immediately (even chunks outside
        // view-distance!) so new maps created while flying around fill completely in 1 tick
        // instead of stalling with blank pixels once managed by MapItemUpdateMixin.
        boolean anyNeedInitialSync = false;
        for (int i = 0, n = overlappingMaps.size(); i < n; i++) {
            if (!overlappingMaps.get(i).initialSyncDone) {
                anyNeedInitialSync = true;
                break;
            }
        }
        if (anyNeedInitialSync) {
            levelScanner.bind(level);
            try {
                boolean hasCeiling = level.dimensionType().hasCeiling();
                for (int i = 0, n = overlappingMaps.size(); i < n; i++) {
                    TrackedMap tm = overlappingMaps.get(i);
                    if (!tm.initialSyncDone && !tm.data.locked) {
                        syncSingleMapRegionLocked(level, tm, hasCeiling);
                    }
                }
            } finally {
                levelScanner.unbind();
            }
        }

        refreshFullyManagedRegistrations();
    }

    /** Populates all pixels of {@code tm} overlapping this region using warm cache + fallback chunk loads. */
    private void syncSingleMapRegionLocked(ServerLevel level, TrackedMap tm, boolean hasCeiling) {
        int minPx = Math.max(0, Math.floorDiv(box.minX() - tm.originX, tm.step));
        int maxPx = Math.min(MAP_SIZE - 1, Math.floorDiv(box.maxX() - tm.originX, tm.step));
        int minPz = Math.max(0, Math.floorDiv(box.minZ() - tm.originZ, tm.step));
        int maxPz = Math.min(MAP_SIZE - 1, Math.floorDiv(box.maxZ() - tm.originZ, tm.step) + 1);
        int count = 0;
        for (int pz = minPz; pz <= maxPz; pz++) {
            int rowBase = pz << 7;
            for (int px = minPx; px <= maxPx; px++) {
                dirtyPixelBuf[count++] = rowBase | px;
            }
        }
        if (count > 0) {
            // Clear syncedPlayers so all online players receive one clean full 128x128 snapshot
            // once the newly-discovered map is populated.
            tm.syncedPlayers.clear();
            updateAndBroadcastPixels(level, tm, count, hasCeiling);
        }
        tm.initialSyncDone = true;
    }

    /**
     * Ensures newly joined or dimension-entering players receive a full 128x128
     * map snapshot so GlowItemFrame / ItemFrame walls render completely immediately
     * (even when paused or before static pixels change) with zero Carpet bot.
     */
    public void syncNewPlayers(ServerLevel level) {
        if (overlappingMaps.isEmpty()) {
            return;
        }
        List<ServerPlayer> players = level.players();
        int playerCount = players.size();
        if (playerCount == 0) {
            return;
        }
        for (int m = 0, mn = overlappingMaps.size(); m < mn; m++) {
            TrackedMap tm = overlappingMaps.get(m);
            if (tm.data.locked) {
                continue;
            }
            ClientboundMapItemDataPacket fullSnapshot = null;
            for (int p = 0; p < playerCount; p++) {
                ServerPlayer sp = players.get(p);
                if (tm.syncedPlayers.add(sp.getUUID())) {
                    if (fullSnapshot == null) {
                        fullSnapshot = buildFullSnapshotPacket(tm);
                    }
                    sp.connection.send(fullSnapshot);
                }
            }
        }
    }

    private static ClientboundMapItemDataPacket buildFullSnapshotPacket(TrackedMap tm) {
        byte[] copy = Arrays.copyOf(tm.data.colors, MAP_SIZE * MAP_SIZE);
        MapItemSavedData.MapPatch fullPatch = new MapItemSavedData.MapPatch(0, 0, MAP_SIZE, MAP_SIZE, copy);
        return new ClientboundMapItemDataPacket(
                tm.mapId,
                tm.data.scale,
                tm.data.locked,
                Optional.empty(),
                Optional.of(fullPatch)
        );
    }

    private void updateCacheBoundsFromMaps() {
        if (overlappingMaps.isEmpty()) {
            surfaceCache.clearAll();
            return;
        }
        int minCx = Integer.MAX_VALUE;
        int minCz = Integer.MAX_VALUE;
        int maxCx = Integer.MIN_VALUE;
        int maxCz = Integer.MIN_VALUE;
        for (int i = 0, n = overlappingMaps.size(); i < n; i++) {
            TrackedMap tm = overlappingMaps.get(i);
            int step = tm.step;
            // Align intersection with region box to pixel boundaries + 1 north slope row.
            int pMinX = Math.max(0, Math.floorDiv(box.minX() - tm.originX, step));
            int pMaxX = Math.min(MAP_SIZE - 1, Math.floorDiv(box.maxX() - tm.originX, step));
            int pMinZ = Math.max(0, Math.floorDiv(box.minZ() - tm.originZ, step)) - 1;
            int pMaxZ = Math.min(MAP_SIZE - 1, Math.floorDiv(box.maxZ() - tm.originZ, step) + 1);
            int wx0 = tm.originX + pMinX * step;
            int wx1 = tm.originX + pMaxX * step + step - 1;
            int wz0 = tm.originZ + pMinZ * step;
            int wz1 = tm.originZ + pMaxZ * step + step - 1;
            minCx = Math.min(minCx, wx0 >> 4);
            maxCx = Math.max(maxCx, wx1 >> 4);
            minCz = Math.min(minCz, wz0 >> 4);
            maxCz = Math.max(maxCz, wz1 >> 4);
        }
        surfaceCache.resizeBounds(minCx, minCz, maxCx, maxCz);
        surfaceCache.resetCoverage();
        for (int i = 0, n = overlappingMaps.size(); i < n; i++) {
            TrackedMap tm = overlappingMaps.get(i);
            int step = tm.step;
            int pMinX = Math.max(0, Math.floorDiv(box.minX() - tm.originX, step));
            int pMaxX = Math.min(MAP_SIZE - 1, Math.floorDiv(box.maxX() - tm.originX, step));
            int pMinZ = Math.max(0, Math.floorDiv(box.minZ() - tm.originZ, step)) - 1;
            int pMaxZ = Math.min(MAP_SIZE - 1, Math.floorDiv(box.maxZ() - tm.originZ, step) + 1);
            int wx0 = tm.originX + pMinX * step;
            int wx1 = tm.originX + pMaxX * step + step - 1;
            int wz0 = tm.originZ + pMinZ * step;
            int wz1 = tm.originZ + pMaxZ * step + step - 1;
            surfaceCache.markCoverageRect(wx0 >> 4, wz0 >> 4, wx1 >> 4, wz1 >> 4);
        }
    }

    private void refreshFullyManagedRegistrations() {
        Set<MapItemSavedData> desired = null;
        for (int i = 0, n = overlappingMaps.size(); i < n; i++) {
            TrackedMap tm = overlappingMaps.get(i);
            // Only suppress vanilla MapItem.update() after our initial full-region sync has
            // populated every pixel inside the region (so newly created maps never stall blank!).
            if (!tm.data.locked
                    && tm.initialSyncDone
                    && box.minX() <= tm.originX && box.maxX() >= tm.maxX()
                    && box.minZ() <= tm.originZ && box.maxZ() >= tm.maxZ()) {
                if (desired == null) {
                    desired = java.util.Collections.newSetFromMap(new IdentityHashMap<>());
                }
                desired.add(tm.data);
            }
        }

        boolean changed = (desired == null && !registeredManagedMaps.isEmpty())
                || (desired != null && !desired.equals(registeredManagedMaps));
        if (!changed) {
            return;
        }

        synchronized (MANAGED_MAP_REFCOUNTS) {
            for (MapItemSavedData oldData : registeredManagedMaps) {
                if (desired == null || !desired.contains(oldData)) {
                    Integer cur = MANAGED_MAP_REFCOUNTS.get(oldData);
                    if (cur != null) {
                        if (cur <= 1) {
                            MANAGED_MAP_REFCOUNTS.remove(oldData);
                        } else {
                            MANAGED_MAP_REFCOUNTS.put(oldData, cur - 1);
                        }
                    }
                }
            }
            if (desired != null) {
                for (MapItemSavedData newData : desired) {
                    if (!registeredManagedMaps.contains(newData)) {
                        MANAGED_MAP_REFCOUNTS.merge(newData, 1, Integer::sum);
                    }
                }
            }
            hasAnyManagedMaps = !MANAGED_MAP_REFCOUNTS.isEmpty();
        }

        registeredManagedMaps.clear();
        if (desired != null) {
            registeredManagedMaps.addAll(desired);
        }
    }

    private static boolean hasNonZeroPixels(byte[] colors) {
        if (colors == null) {
            return false;
        }
        for (int i = 0, n = colors.length; i < n; i++) {
            if (colors[i] != 0) {
                return true;
            }
        }
        return false;
    }

    private static int effectiveSurfaceColorId(
            BlockState state,
            int rawColorId,
            FluidState fluid,
            ServerLevel level,
            BlockPos pos
    ) {
        if (!fluid.isEmpty() && !state.isFaceSturdy(level, pos, Direction.UP)) {
            return fluid.createLegacyBlock().getMapColor(level, pos).id;
        }
        return rawColorId;
    }

    /**
     * Incremental O(1) update hook called directly from {@link RegionEngine}'s
     * block-delta loop with the exact {@code (wx, wy, wz, oldState, newState)}.
     */
    public void onBlockChanged(
            ServerLevel level,
            LevelChunk chunk,
            int wx,
            int wy,
            int wz,
            BlockState oldState,
            BlockState newState
    ) {
        if (overlappingMaps.isEmpty() || surfaceCache.canSkipBlockDeltaFast(wx, wy, wz)) {
            return;
        }
        // Fast skip for property-only changes on the same non-fluid block with identical MapColor
        // (e.g. redstone wire power 0..15, repeater powered/delay, observer powered).
        FluidState oldFluid = oldState.getFluidState();
        FluidState newFluid = newState.getFluidState();
        boolean oldFluidEmpty = oldFluid.isEmpty();
        boolean newFluidEmpty = newFluid.isEmpty();
        scratchPos.set(wx, wy, wz);
        int newRawId = newState.getMapColor(level, scratchPos).id;
        if (oldState.getBlock() == newState.getBlock()
                && oldFluidEmpty && newFluidEmpty
                && oldState.getMapColor(level, scratchPos).id == newRawId) {
            return;
        }

        int newEffId = (newRawId != 0 && !newFluidEmpty)
                ? effectiveSurfaceColorId(newState, newRawId, newFluid, level, scratchPos)
                : newRawId;

        surfaceCache.onBlockDelta(
                wx, wy, wz,
                level.getMinY(),
                newRawId,
                newEffId,
                !newFluidEmpty,
                newState.isAir()
        );
    }

    /** Convenience overload without a pre-fetched {@link LevelChunk}. */
    public void onBlockChanged(
            ServerLevel level,
            int wx,
            int wy,
            int wz,
            BlockState oldState,
            BlockState newState
    ) {
        onBlockChanged(level, null, wx, wy, wz, oldState, newState);
    }

    /** Record a world XZ column whose top surface or block/fluid type changed (legacy / fallback). */
    public void markColumnDirty(int wx, int wz) {
        if (overlappingMaps.isEmpty()) {
            return;
        }
        surfaceCache.invalidateColumn(wx, wz, true);
    }

    /** Invalidates a single column after an external (player/WorldEdit) edit. */
    public void invalidateColumn(int wx, int wz) {
        if (overlappingMaps.isEmpty()) {
            return;
        }
        surfaceCache.invalidateColumn(wx, wz, true);
    }

    /** Recompute only dirty pixels across overlapping maps and broadcast minimal band packets. */
    public int flushDirtyPixels(ServerLevel level) {
        if (!surfaceCache.hasDirtyColumns() || overlappingMaps.isEmpty()) {
            surfaceCache.clearDirtyFlags();
            return 0;
        }
        long t0 = System.nanoTime();
        int totalChanged = 0;

        levelScanner.bind(level);
        try {
            boolean hasCeiling = level.dimensionType().hasCeiling();
            for (int m = 0, mn = overlappingMaps.size(); m < mn; m++) {
                TrackedMap tm = overlappingMaps.get(m);
                if (tm.data.locked) {
                    continue;
                }
                int dirtyCount = collectDirtyPixelsForMap(tm);
                if (dirtyCount == 0) {
                    continue;
                }
                totalChanged += updateAndBroadcastPixels(level, tm, dirtyCount, hasCeiling);
            }
        } finally {
            levelScanner.unbind();
            surfaceCache.clearDirtyFlags();
        }

        lastPixelsUpdated = totalChanged;
        lastSyncNs = System.nanoTime() - t0;
        return totalChanged;
    }

    /** Force-recompute every map pixel overlapping this region and push adaptive band patches. */
    public int forceSyncRegionMaps(ServerLevel level) {
        discoverOverlappingMaps(level, true);
        if (overlappingMaps.isEmpty()) {
            return 0;
        }
        long t0 = System.nanoTime();
        // Invalidate cached columns in the region box so forceSync reflects fresh world state
        // while warming the cache for subsequent incremental ticks.
        surfaceCache.invalidateBox(box.minX(), box.minZ(), box.maxX(), box.maxZ());
        surfaceCache.clearDirtyFlags();

        int totalChanged = 0;
        levelScanner.bind(level);
        try {
            boolean hasCeiling = level.dimensionType().hasCeiling();
            for (int m = 0, mn = overlappingMaps.size(); m < mn; m++) {
                TrackedMap tm = overlappingMaps.get(m);
                if (tm.data.locked) {
                    continue;
                }
                int minPx = Math.max(0, Math.floorDiv(box.minX() - tm.originX, tm.step));
                int maxPx = Math.min(MAP_SIZE - 1, Math.floorDiv(box.maxX() - tm.originX, tm.step));
                int minPz = Math.max(0, Math.floorDiv(box.minZ() - tm.originZ, tm.step));
                int maxPz = Math.min(MAP_SIZE - 1, Math.floorDiv(box.maxZ() - tm.originZ, tm.step) + 1);
                int count = 0;
                for (int pz = minPz; pz <= maxPz; pz++) {
                    int rowBase = pz << 7;
                    for (int px = minPx; px <= maxPx; px++) {
                        dirtyPixelBuf[count++] = rowBase | px;
                    }
                }
                if (count > 0) {
                    tm.syncedPlayers.clear();
                    totalChanged += updateAndBroadcastPixels(level, tm, count, hasCeiling);
                    tm.initialSyncDone = true;
                }
            }
        } finally {
            levelScanner.unbind();
        }

        refreshFullyManagedRegistrations();
        lastPixelsUpdated = totalChanged;
        lastSyncNs = System.nanoTime() - t0;
        return totalChanged;
    }

    private int collectDirtyPixelsForMap(TrackedMap tm) {
        int stamp = nextStamp();
        int count = 0;
        int step = tm.step;
        int shift = Integer.numberOfTrailingZeros(step);
        int ox = tm.originX;
        int oz = tm.originZ;
        int maxX = tm.maxX();
        int maxZ = tm.maxZ();
        int minZWithBorder = oz - step;

        int dirtyChunks = surfaceCache.getDirtyChunkCount();
        for (int ci = 0; ci < dirtyChunks; ci++) {
            ColumnChunkCache cc = surfaceCache.getDirtyChunk(ci);
            int baseWx = cc.cx << 4;
            int baseWz = cc.cz << 4;
            if (baseWx + 15 < ox || baseWx > maxX || baseWz + 15 < minZWithBorder || baseWz > maxZ) {
                continue;
            }
            for (int w = 0; w < 4; w++) {
                long bits = cc.dirtyBits[w];
                if (bits == 0L) {
                    continue;
                }
                long hBits = cc.heightDirtyBits[w];
                int wordOffset = w << 6;
                while (bits != 0L) {
                    int bitIdx = Long.numberOfTrailingZeros(bits);
                    bits &= bits - 1L;
                    int local = wordOffset | bitIdx;
                    int wx = baseWx | (local & 15);
                    int wz = baseWz | (local >>> 4);
                    if (wx < ox || wx > maxX || wz < minZWithBorder || wz > maxZ) {
                        continue;
                    }
                    int px = (wx - ox) >> shift;
                    int pz = (wz - oz) >> shift;
                    if (px < 0 || px >= MAP_SIZE) {
                        continue;
                    }
                    if (pz >= 0 && pz < MAP_SIZE) {
                        int idx = (pz << 7) | px;
                        if (pixelStamp[idx] != stamp) {
                            pixelStamp[idx] = stamp;
                            dirtyPixelBuf[count++] = idx;
                        }
                    }
                    // Vanilla north-south slope shading depends on (px, pz) ONLY when
                    // surface height changed! Flat color swaps skip the south neighbor.
                    if ((hBits & (1L << bitIdx)) != 0L) {
                        int southPz = pz + 1;
                        if (southPz >= 0 && southPz < MAP_SIZE) {
                            int idx = (southPz << 7) | px;
                            if (pixelStamp[idx] != stamp) {
                                pixelStamp[idx] = stamp;
                                dirtyPixelBuf[count++] = idx;
                            }
                        }
                    }
                }
            }
        }
        return count;
    }

    private int nextStamp() {
        currentStamp++;
        if (currentStamp == Integer.MAX_VALUE) {
            Arrays.fill(pixelStamp, 0);
            currentStamp = 1;
        }
        return currentStamp;
    }

    private int updateAndBroadcastPixels(ServerLevel level, TrackedMap tm, int dirtyCount, boolean hasCeiling) {
        byte[] colors = tm.data.colors;
        int step = tm.step;
        int ox = tm.originX;
        int oz = tm.originZ;
        int changed = 0;

        bandPacker.reset();

        for (int i = 0; i < dirtyCount; i++) {
            int idx = dirtyPixelBuf[i];
            int px = idx & 127;
            int pz = idx >>> 7;

            int result;
            if (hasCeiling) {
                result = MapPixelMath.computeCeilingPixel(ox + px * step, oz + pz * step) & 0xFF;
            } else if (step == 1) {
                result = surfaceCache.computePixelScale0(ox + px, oz + pz, px, pz, levelScanner);
            } else {
                result = surfaceCache.computePixelScaled(
                        ox + px * step, oz + pz * step, step, px, pz,
                        levelScanner, scratchColorCounts, scratchTouchedColors
                );
            }

            if (result == Integer.MIN_VALUE) {
                continue; // Unloaded/empty chunk: match vanilla by leaving existing pixel intact.
            }

            byte newPacked = (byte) result;
            if (colors[idx] != newPacked) {
                // Direct write + single setDirty() below eliminates duplicate vanilla
                // HoldingPlayer.markColorsDirty full-rect packet resends while preserving
                // disk persistence and initial sync for newly-holding players!
                colors[idx] = newPacked;
                changed++;
                bandPacker.markPixel(px, pz);
            }
        }

        if (changed == 0) {
            return 0;
        }

        tm.data.setDirty();

        List<ServerPlayer> players = level.players();
        int playerCount = players.size();
        if (playerCount == 0) {
            return changed;
        }

        // Any newly joined / dimension-entering player gets one crisp 128x128 full snapshot
        // containing this tick's updates (skipping redundant band packets on this tick).
        ClientboundMapItemDataPacket fullSnapshot = null;
        boolean[] justFullSynced = null;
        int alreadySyncedCount = 0;
        for (int p = 0; p < playerCount; p++) {
            ServerPlayer sp = players.get(p);
            if (!tm.syncedPlayers.contains(sp.getUUID())) {
                tm.syncedPlayers.add(sp.getUUID());
                if (fullSnapshot == null) {
                    fullSnapshot = buildFullSnapshotPacket(tm);
                    justFullSynced = new boolean[playerCount];
                }
                justFullSynced[p] = true;
                sp.connection.send(fullSnapshot);
            } else {
                alreadySyncedCount++;
            }
        }
        if (alreadySyncedCount == 0) {
            return changed;
        }

        int bandCount = bandPacker.packBands();
        for (int b = 0; b < bandCount; b++) {
            int minPx = bandPacker.bandMinX[b];
            int maxPx = bandPacker.bandMaxX[b];
            int minPz = bandPacker.bandMinZ[b];
            int maxPz = bandPacker.bandMaxZ[b];
            int w = maxPx - minPx + 1;
            int h = maxPz - minPz + 1;
            byte[] patchBytes = new byte[w * h];
            for (int z = 0; z < h; z++) {
                System.arraycopy(colors, (minPz + z) * MAP_SIZE + minPx, patchBytes, z * w, w);
            }
            MapItemSavedData.MapPatch patch = new MapItemSavedData.MapPatch(minPx, minPz, w, h, patchBytes);
            ClientboundMapItemDataPacket packet = new ClientboundMapItemDataPacket(
                    tm.mapId,
                    tm.data.scale,
                    tm.data.locked,
                    Optional.empty(),
                    Optional.of(patch)
            );
            for (int p = 0; p < playerCount; p++) {
                if (justFullSynced == null || !justFullSynced[p]) {
                    players.get(p).connection.send(packet);
                }
            }
        }

        return changed;
    }
}
