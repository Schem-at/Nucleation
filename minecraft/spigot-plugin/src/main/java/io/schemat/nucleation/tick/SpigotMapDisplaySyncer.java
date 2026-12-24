package io.schemat.nucleation.tick;

import java.io.IOException;
import java.nio.file.DirectoryStream;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.HashMap;
import java.util.HashSet;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.UUID;
import org.bukkit.Bukkit;
import org.bukkit.Chunk;
import org.bukkit.ChunkSnapshot;
import org.bukkit.HeightMap;
import org.bukkit.Material;
import org.bukkit.World;
import org.bukkit.block.Block;
import org.bukkit.block.data.BlockData;
import org.bukkit.block.data.Waterlogged;
import org.bukkit.entity.ItemFrame;
import org.bukkit.entity.Player;
import org.bukkit.inventory.ItemStack;
import org.bukkit.inventory.PlayerInventory;
import org.bukkit.inventory.meta.MapMeta;
import org.bukkit.map.MapCanvas;
import org.bukkit.map.MapPalette;
import org.bukkit.map.MapRenderer;
import org.bukkit.map.MapView;

/**
 * High-performance pure-Bukkit O(changed surface columns) map-display propagator
 * for Spigot/Paper/Purpur regions with 100% vanilla MC 26.3 {@code MapItem.update()} parity.
 *
 * <p>Architectural parity with Fabric's {@code MapDisplaySyncer}:
 * <ul>
 *   <li><b>Per-chunk coverage mask</b>: O(1) rejection for block deltas in chunks not
 *       covered by any overlapping map (zero {@code Block.getBlockData()} calls).</li>
 *   <li><b>Incremental chunk-tiled per-column surface cache</b> ({@code topY},
 *       {@code colorId}, {@code waterDepth}): underground block changes strictly below
 *       an opaque surface skip in O(1); surface replacements and blocks above update
 *       in O(1) with zero chunk reads; surface removals scan downward from {@code wy - 1}.</li>
 *   <li><b>Height-change tracking</b>: flat color swaps at constant {@code topY} skip
 *       south-neighbor slope recomputations.</li>
 *   <li><b>Zero-allocation {@code int[64]} voting histogram</b> for {@code scale >= 1}
 *       with exact vanilla first-appearance tie-breaking, plus unrolled {@code scale=1}
 *       fast path.</li>
 *   <li><b>Adaptive multi-band dirty-rect packer</b> ({@link AdaptiveBandPacker}):
 *       writes only changed band rectangles into a non-contextual {@link MapRenderer}
 *       overlay per map and calls {@link Player#sendMap(MapView)} strictly for maps
 *       whose rendered pixels actually changed — scaling effortlessly to 6+ simultaneous
 *       ItemFrame/GlowItemFrame displays (e.g. Rubik's Cube faces) with zero Carpet bot.</li>
 * </ul>
 */
final class SpigotMapDisplaySyncer {
    static final int MAP_SIZE = 128;
    private static final int RESCAN_INTERVAL_TICKS = 100;

    // -------------------------------------------------------------------------
    // Exact MapColor RGB -> MC MapColor ID table derived from Bukkit MapPalette
    // -------------------------------------------------------------------------
    private static final Map<Integer, Integer> RGB_TO_MAP_COLOR_ID = new HashMap<>(96);
    private static final int MAX_KNOWN_MAP_COLOR_ID;

    static {
        int maxId = 0;
        for (int id = 1; id < MapPixelMath.MAX_MAP_COLORS; id++) {
            try {
                // Brightness 2 (HIGH) == exact base MapColor RGB (255/255 multiplier).
                java.awt.Color c = MapPalette.getColor((byte) ((id << 2) | MapPixelMath.BRIGHTNESS_HIGH));
                if (c != null) {
                    int rgb = c.getRGB() & 0xFFFFFF;
                    RGB_TO_MAP_COLOR_ID.putIfAbsent(rgb, id);
                    maxId = id;
                }
            } catch (IndexOutOfBoundsException | IllegalArgumentException stop) {
                break;
            }
        }
        MAX_KNOWN_MAP_COLOR_ID = maxId;
    }

    // -------------------------------------------------------------------------
    // Pure vanilla MC 26.3 MapItem.update() math
    // -------------------------------------------------------------------------
    static final class MapPixelMath {
        static final int WATER_COLOR_ID = 12;      // MapColor.WATER.id
        static final int FIRE_COLOR_ID = 4;        // MapColor.FIRE.id (LAVA)
        static final int STONE_COLOR_ID = 11;      // MapColor.STONE.id (BEDROCK)
        static final int DIRT_COLOR_ID = 10;       // MapColor.DIRT.id
        static final int MAX_MAP_COLORS = 64;

        static final int BRIGHTNESS_LOW = 0;
        static final int BRIGHTNESS_NORMAL = 1;
        static final int BRIGHTNESS_HIGH = 2;

        private MapPixelMath() {}

        static int mapOrigin(int center, int step) {
            return (center / step - 64) * step;
        }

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

        static byte computeCeilingPixel(int baseX, int baseZ) {
            int h = baseX + baseZ * 231871;
            h = h * h * 31287121 + h * 11;
            int dominantId = ((h >> 20) & 1) == 0 ? DIRT_COLOR_ID : STONE_COLOR_ID;
            return (byte) ((dominantId << 2) | BRIGHTNESS_NORMAL);
        }
    }

    // -------------------------------------------------------------------------
    // Zero-allocation adaptive multi-band dirty-rect packer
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

        int packBands() {
            if (minDirtyRow > maxDirtyRow) {
                return 0;
            }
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
    // Chunk-tiled incremental per-column surface cache
    // -------------------------------------------------------------------------
    static final class ColumnSample {
        int topY;
        int colorId;
        int waterDepth;
    }

    interface ColumnScanner {
        boolean scanColumn(int wx, int wz, int startYHint, boolean useWorldSurface, ColumnSample out);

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
        private static final int MAX_FLAT_CHUNK_SLOTS = 65_536;

        private int minCx = 0;
        private int minCz = 0;
        private int maxCx = -1;
        private int maxCz = -1;
        private int chunksW = 0;
        private boolean sparseFallback = false;
        private ColumnChunkCache[] chunkCaches = new ColumnChunkCache[0];
        private boolean[] chunkCovered = new boolean[0];
        private Map<Long, ColumnChunkCache> sparseCaches = null;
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
         * O(1) pre-filter called before {@code Block.getBlockData()}: returns {@code true}
         * if {@code (wx, wy, wz)} is guaranteed unable to affect any overlapping map
         * (either outside every map's chunk coverage or strictly below an already-cached
         * opaque non-fluid surface).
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
                Map<Long, ColumnChunkCache> nextSparse = new HashMap<>(256);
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
                chunkCovered = new boolean[0];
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
                    if (cz < newMinCz || cz > newMaxCz) continue;
                    int oldRow = dz * chunksW;
                    int newRow = (cz - newMinCz) * newW;
                    for (int dx = 0; dx < chunksW; dx++) {
                        int cx = minCx + dx;
                        if (cx < newMinCx || cx > newMaxCx) continue;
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
            if (cx < minCx || cx > maxCx || cz < minCz || cz > maxCz) return null;
            if (!sparseFallback) {
                return chunkCaches[(cz - minCz) * chunksW + (cx - minCx)];
            }
            return sparseCaches != null ? sparseCaches.get(packChunkKey(cx, cz)) : null;
        }

        ColumnChunkCache getOrCreateChunkCache(int cx, int cz) {
            if (cx < minCx || cx > maxCx || cz < minCz || cz > maxCz) return null;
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

        void invalidateColumn(int wx, int wz, boolean markDirty) {
            ColumnChunkCache cc = markDirty
                    ? getOrCreateChunkCache(wx >> 4, wz >> 4)
                    : getChunkCacheIfPresent(wx >> 4, wz >> 4);
            if (cc == null) return;
            int local = ((wz & 15) << 4) | (wx & 15);
            cc.topY[local] = ColumnChunkCache.UNINITIALIZED_Y;
            cc.colorId[local] = 0;
            cc.waterDepth[local] = 0;
            if (markDirty) {
                markDirtyInternal(cc, local, true);
            }
        }

        void invalidateBox(int minX, int minZ, int maxX, int maxZ) {
            if (!hasBounds()) return;
            int cMinX = Math.max(minCx, minX >> 4);
            int cMaxX = Math.min(maxCx, maxX >> 4);
            int cMinZ = Math.max(minCz, minZ >> 4);
            int cMaxZ = Math.min(maxCz, maxZ >> 4);
            for (int cz = cMinZ; cz <= cMaxZ; cz++) {
                int z0 = Math.max(0, minZ - (cz << 4));
                int z1 = Math.min(15, maxZ - (cz << 4));
                for (int cx = cMinX; cx <= cMaxX; cx++) {
                    ColumnChunkCache cc = getChunkCacheIfPresent(cx, cz);
                    if (cc == null) continue;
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

        void onBlockDelta(
                int wx,
                int wy,
                int wz,
                int minY,
                int newRawColorId,
                int newEffectiveColorId,
                boolean newHasFluid
        ) {
            ColumnChunkCache cc = getOrCreateChunkCache(wx >> 4, wz >> 4);
            if (cc == null) return;
            int local = ((wz & 15) << 4) | (wx & 15);
            short cachedY = cc.topY[local];

            if (cachedY == ColumnChunkCache.UNINITIALIZED_Y) {
                markDirtyInternal(cc, local, true);
                return;
            }

            int meta = cc.colorId[local] & 0xFF;
            boolean needsRescan = (meta & ColumnChunkCache.NEEDS_RESCAN_BIT) != 0;

            if (needsRescan) {
                if (wy > cachedY) {
                    if (newRawColorId != 0) {
                        cc.topY[local] = (short) wy;
                        cc.colorId[local] = (byte) newEffectiveColorId;
                        cc.waterDepth[local] = (newHasFluid && wy > minY)
                                ? ColumnChunkCache.WATER_DEPTH_DIRTY : 0;
                        markDirtyInternal(cc, local, true);
                    }
                } else if (wy == cachedY && newRawColorId == 0 && wy > minY) {
                    cc.topY[local] = (short) (wy - 1);
                }
                return;
            }

            int cachedColor = meta & ColumnChunkCache.COLOR_MASK;
            short cachedWd = cc.waterDepth[local];

            if (wy < cachedY) {
                if (cachedWd == 0) {
                    return;
                }
                if (cachedWd == ColumnChunkCache.WATER_DEPTH_DIRTY || wy >= cachedY - cachedWd - 1) {
                    cc.waterDepth[local] = ColumnChunkCache.WATER_DEPTH_DIRTY;
                    markDirtyInternal(cc, local, false);
                }
                return;
            }

            if (wy > cachedY) {
                if (newRawColorId != 0) {
                    cc.topY[local] = (short) wy;
                    cc.colorId[local] = (byte) newEffectiveColorId;
                    cc.waterDepth[local] = (newHasFluid && wy > minY)
                            ? ColumnChunkCache.WATER_DEPTH_DIRTY : 0;
                    markDirtyInternal(cc, local, true);
                } else if (cachedY == minY
                        && (cachedColor == 0 || cachedColor == MapPixelMath.STONE_COLOR_ID)) {
                    cc.topY[local] = ColumnChunkCache.UNINITIALIZED_Y;
                    cc.colorId[local] = 0;
                    cc.waterDepth[local] = 0;
                    markDirtyInternal(cc, local, true);
                }
                return;
            }

            // wy == cachedY
            if (newRawColorId != 0) {
                short newWd;
                if (!newHasFluid || wy <= minY) {
                    newWd = 0;
                } else if (cachedWd > 0) {
                    newWd = cachedWd;
                } else {
                    newWd = ColumnChunkCache.WATER_DEPTH_DIRTY;
                }
                if (newEffectiveColorId != cachedColor || newWd != cachedWd) {
                    cc.colorId[local] = (byte) newEffectiveColorId;
                    cc.waterDepth[local] = newWd;
                    markDirtyInternal(cc, local, false);
                }
                return;
            }

            if (wy <= minY) {
                cc.topY[local] = ColumnChunkCache.UNINITIALIZED_Y;
                cc.colorId[local] = 0;
                cc.waterDepth[local] = 0;
            } else {
                cc.topY[local] = (short) (wy - 1);
                cc.colorId[local] = (byte) ColumnChunkCache.NEEDS_RESCAN_BIT;
                cc.waterDepth[local] = 0;
            }
            markDirtyInternal(cc, local, true);
        }

        boolean resolveEntry(ColumnChunkCache cc, int local, int wx, int wz, ColumnScanner scanner) {
            short y = cc.topY[local];
            if (y == ColumnChunkCache.UNINITIALIZED_Y) {
                if (!scanner.scanColumn(wx, wz, 0, true, scratchSample)) return false;
                cc.topY[local] = (short) scratchSample.topY;
                cc.colorId[local] = (byte) scratchSample.colorId;
                cc.waterDepth[local] = (short) scratchSample.waterDepth;
                return true;
            }
            int meta = cc.colorId[local] & 0xFF;
            if ((meta & ColumnChunkCache.NEEDS_RESCAN_BIT) != 0) {
                if (!scanner.scanColumn(wx, wz, y, false, scratchSample)) return false;
                cc.topY[local] = (short) scratchSample.topY;
                cc.colorId[local] = (byte) scratchSample.colorId;
                cc.waterDepth[local] = (short) scratchSample.waterDepth;
                return true;
            }
            if (cc.waterDepth[local] == ColumnChunkCache.WATER_DEPTH_DIRTY) {
                int wd = scanner.measureWaterDepth(wx, wz, y);
                if (wd < 0) return false;
                cc.waterDepth[local] = (short) wd;
            }
            return true;
        }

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
                    if (!resolveEntry(cc, local, wx, wz, scanner)) return Integer.MIN_VALUE;
                    y = cc.topY[local];
                    meta = cc.colorId[local] & 0xFF;
                    wd = cc.waterDepth[local];
                }
                topY = y;
                colorId = meta & ColumnChunkCache.COLOR_MASK;
                waterDepth = wd;
            } else {
                if (!scanner.scanColumn(wx, wz, 0, true, scratchSample)) return Integer.MIN_VALUE;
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

            int dominantId;
            if (c0 == c1 || c0 == c2 || c0 == c3) {
                dominantId = c0;
            } else if (c1 == c2 || c1 == c3) {
                dominantId = c1;
            } else if (c2 == c3) {
                dominantId = c2;
            } else {
                dominantId = c0;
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
                        if (!resolveEntry(ncc, ni00, baseX, nBaseZ, scanner))
                            return MapPixelMath.packPixelColor(dominantId, waterDepthSum, ySum, 0, 2, px, pz) & 0xFF;
                        ny00 = nTopYs[ni00];
                    }
                    short ny01 = nTopYs[ni01];
                    if (ny01 == ColumnChunkCache.UNINITIALIZED_Y || (nColorIds[ni01] & ColumnChunkCache.NEEDS_RESCAN_BIT) != 0) {
                        if (!resolveEntry(ncc, ni01, baseX, nBaseZ + 1, scanner))
                            return MapPixelMath.packPixelColor(dominantId, waterDepthSum, ySum, 0, 2, px, pz) & 0xFF;
                        ny01 = nTopYs[ni01];
                    }
                    short ny10 = nTopYs[ni10];
                    if (ny10 == ColumnChunkCache.UNINITIALIZED_Y || (nColorIds[ni10] & ColumnChunkCache.NEEDS_RESCAN_BIT) != 0) {
                        if (!resolveEntry(ncc, ni10, baseX + 1, nBaseZ, scanner))
                            return MapPixelMath.packPixelColor(dominantId, waterDepthSum, ySum, 0, 2, px, pz) & 0xFF;
                        ny10 = nTopYs[ni10];
                    }
                    short ny11 = nTopYs[ni11];
                    if (ny11 == ColumnChunkCache.UNINITIALIZED_Y || (nColorIds[ni11] & ColumnChunkCache.NEEDS_RESCAN_BIT) != 0) {
                        if (!resolveEntry(ncc, ni11, baseX + 1, nBaseZ + 1, scanner))
                            return MapPixelMath.packPixelColor(dominantId, waterDepthSum, ySum, 0, 2, px, pz) & 0xFF;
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
    // Per-map state & lightweight non-contextual MapRenderer overlay
    // -------------------------------------------------------------------------
    private static final class TrackedMap {
        final int mapId;
        final MapView view;
        final int step;
        final int originX;
        final int originZ;
        final byte[] colors = new byte[MAP_SIZE * MAP_SIZE];
        final boolean[] ownedPixels = new boolean[MAP_SIZE * MAP_SIZE];
        final Set<UUID> syncedPlayers = new HashSet<>(4);
        boolean initialSyncDone = false;

        // Pending dirty bands for the non-contextual MapCanvas overlay
        boolean fullCanvasDirty = false;
        int pendingBandCount = 0;
        final int[] pendingMinX = new int[AdaptiveBandPacker.MAX_PATCHES_PER_TICK];
        final int[] pendingMaxX = new int[AdaptiveBandPacker.MAX_PATCHES_PER_TICK];
        final int[] pendingMinZ = new int[AdaptiveBandPacker.MAX_PATCHES_PER_TICK];
        final int[] pendingMaxZ = new int[AdaptiveBandPacker.MAX_PATCHES_PER_TICK];
        final NucleationMapRenderer renderer;

        TrackedMap(int mapId, MapView view, int step, int originX, int originZ) {
            this.mapId = mapId;
            this.view = view;
            this.step = step;
            this.originX = originX;
            this.originZ = originZ;
            this.renderer = new NucleationMapRenderer(this);
            this.view.addRenderer(this.renderer);
        }

        int maxX() {
            return originX + MAP_SIZE * step - 1;
        }

        int maxZ() {
            return originZ + MAP_SIZE * step - 1;
        }

        void detachRenderer() {
            try {
                view.removeRenderer(renderer);
            } catch (RuntimeException ignored) {
            }
        }
    }

    private static final class NucleationMapRenderer extends MapRenderer {
        private final TrackedMap owner;

        NucleationMapRenderer(TrackedMap owner) {
            super(false); // Non-contextual: shared MapCanvas across all viewers
            this.owner = owner;
        }

        @Override
        @SuppressWarnings("deprecation")
        public void render(MapView map, MapCanvas canvas, Player player) {
            if (owner.fullCanvasDirty) {
                byte[] colors = owner.colors;
                boolean[] owned = owner.ownedPixels;
                for (int idx = 0; idx < MAP_SIZE * MAP_SIZE; idx++) {
                    if (owned[idx]) {
                        canvas.setPixel(idx & 127, idx >>> 7, colors[idx]);
                    }
                }
                owner.fullCanvasDirty = false;
                owner.pendingBandCount = 0;
                return;
            }
            int bands = owner.pendingBandCount;
            if (bands <= 0) {
                return;
            }
            byte[] colors = owner.colors;
            boolean[] owned = owner.ownedPixels;
            for (int b = 0; b < bands; b++) {
                int minX = owner.pendingMinX[b];
                int maxX = owner.pendingMaxX[b];
                int minZ = owner.pendingMinZ[b];
                int maxZ = owner.pendingMaxZ[b];
                for (int pz = minZ; pz <= maxZ; pz++) {
                    int row = pz << 7;
                    for (int px = minX; px <= maxX; px++) {
                        int idx = row | px;
                        if (owned[idx]) {
                            canvas.setPixel(px, pz, colors[idx]);
                        }
                    }
                }
            }
            owner.pendingBandCount = 0;
        }
    }

    // -------------------------------------------------------------------------
    // Pure-Bukkit column scanner (supports bulk ChunkSnapshot & fast Chunk modes)
    // -------------------------------------------------------------------------
    private final class WorldColumnScanner implements ColumnScanner {
        private World world;
        private int minY;
        private int maxY;
        private boolean bulkMode;
        private Chunk cachedChunk;
        private ChunkSnapshot cachedSnapshot;
        private int cachedCx = Integer.MIN_VALUE;
        private int cachedCz = Integer.MIN_VALUE;

        void bind(World world, boolean bulkMode) {
            this.world = world;
            this.minY = world.getMinHeight();
            this.maxY = world.getMaxHeight() - 1;
            this.bulkMode = bulkMode;
            this.cachedChunk = null;
            this.cachedSnapshot = null;
            this.cachedCx = Integer.MIN_VALUE;
            this.cachedCz = Integer.MIN_VALUE;
        }

        void unbind() {
            this.world = null;
            this.cachedChunk = null;
            this.cachedSnapshot = null;
        }

        private boolean loadChunk(int cx, int cz) {
            if (cx == cachedCx && cz == cachedCz) {
                return bulkMode ? (cachedSnapshot != null) : (cachedChunk != null);
            }
            cachedCx = cx;
            cachedCz = cz;
            cachedChunk = null;
            cachedSnapshot = null;
            if (world == null) return false;
            boolean loaded = world.isChunkLoaded(cx, cz);
            if (!loaded && !surfaceCache.isChunkInBounds(cx, cz)) {
                return false;
            }
            Chunk ch = world.getChunkAt(cx, cz);
            cachedChunk = ch;
            if (bulkMode) {
                cachedSnapshot = ch.getChunkSnapshot(false, false, false);
            }
            return true;
        }

        @Override
        public boolean scanColumn(int wx, int wz, int startYHint, boolean useWorldSurface, ColumnSample out) {
            int cx = wx >> 4;
            int cz = wz >> 4;
            if (!loadChunk(cx, cz)) {
                return false;
            }
            int lx = wx & 15;
            int lz = wz & 15;
            if (bulkMode) {
                return scanColumnBulk(cachedSnapshot, lx, lz, startYHint, useWorldSurface, out);
            }
            return scanColumnLive(cachedChunk, wx, wz, lx, lz, startYHint, useWorldSurface, out);
        }

        private boolean scanColumnBulk(
                ChunkSnapshot snap,
                int lx,
                int lz,
                int startYHint,
                boolean useWorldSurface,
                ColumnSample out
        ) {
            int startY;
            if (useWorldSurface) {
                int hmTop = snap.getHighestBlockYAt(lx, lz);
                if (hmTop < minY) {
                    out.topY = minY;
                    out.colorId = MapPixelMath.STONE_COLOR_ID;
                    out.waterDepth = 0;
                    return true;
                }
                startY = hmTop;
            } else {
                startY = startYHint;
            }
            if (startY > maxY) startY = maxY;
            if (startY < minY) {
                int hmTop = snap.getHighestBlockYAt(lx, lz);
                out.topY = minY;
                out.colorId = (hmTop < minY) ? MapPixelMath.STONE_COLOR_ID : 0;
                out.waterDepth = 0;
                return true;
            }

            int startSecIdx = (startY - minY) >> 4;
            for (int secIdx = startSecIdx; secIdx >= 0; secIdx--) {
                if (snap.isSectionEmpty(secIdx)) {
                    continue;
                }
                int lyStart = (secIdx == startSecIdx) ? ((startY - minY) & 15) : 15;
                int sectionBaseY = minY + (secIdx << 4);
                for (int ly = lyStart; ly >= 0; ly--) {
                    int wy = sectionBaseY + ly;
                    BlockData data = snap.getBlockData(lx, wy, lz);
                    if (data.getMaterial().isAir()) {
                        continue;
                    }
                    int rawId = rawMapColorId(data);
                    if (rawId != 0) {
                        boolean fluid = hasFluid(data);
                        out.topY = wy;
                        if (!fluid) {
                            out.colorId = rawId;
                            out.waterDepth = 0;
                        } else {
                            out.colorId = effectiveSurfaceColorId(data, rawId);
                            out.waterDepth = (wy > minY)
                                    ? measureWaterDepthSnapshot(snap, lx, lz, wy)
                                    : 0;
                        }
                        return true;
                    }
                }
            }

            out.topY = minY;
            if (!useWorldSurface && snap.getHighestBlockYAt(lx, lz) < minY) {
                out.colorId = MapPixelMath.STONE_COLOR_ID;
            } else {
                out.colorId = 0;
            }
            out.waterDepth = 0;
            return true;
        }

        private boolean scanColumnLive(
                Chunk chunk,
                int wx,
                int wz,
                int lx,
                int lz,
                int startYHint,
                boolean useWorldSurface,
                ColumnSample out
        ) {
            int startY;
            if (useWorldSurface) {
                int hmTop = world.getHighestBlockYAt(wx, wz, HeightMap.WORLD_SURFACE);
                if (hmTop < minY) {
                    out.topY = minY;
                    out.colorId = MapPixelMath.STONE_COLOR_ID;
                    out.waterDepth = 0;
                    return true;
                }
                startY = hmTop;
            } else {
                startY = startYHint;
            }
            if (startY > maxY) startY = maxY;
            if (startY < minY) {
                int hmTop = world.getHighestBlockYAt(wx, wz, HeightMap.WORLD_SURFACE);
                out.topY = minY;
                out.colorId = (hmTop < minY) ? MapPixelMath.STONE_COLOR_ID : 0;
                out.waterDepth = 0;
                return true;
            }

            for (int wy = startY; wy >= minY; wy--) {
                Block b = chunk.getBlock(lx, wy, lz);
                if (b.getType().isAir()) {
                    continue;
                }
                BlockData data = b.getBlockData();
                int rawId = rawMapColorId(data);
                if (rawId != 0) {
                    boolean fluid = hasFluid(data);
                    out.topY = wy;
                    if (!fluid) {
                        out.colorId = rawId;
                        out.waterDepth = 0;
                    } else {
                        out.colorId = effectiveSurfaceColorId(data, rawId);
                        out.waterDepth = (wy > minY)
                                ? measureWaterDepthChunk(chunk, lx, lz, wy)
                                : 0;
                    }
                    return true;
                }
            }

            out.topY = minY;
            if (!useWorldSurface && world.getHighestBlockYAt(wx, wz, HeightMap.WORLD_SURFACE) < minY) {
                out.colorId = MapPixelMath.STONE_COLOR_ID;
            } else {
                out.colorId = 0;
            }
            out.waterDepth = 0;
            return true;
        }

        @Override
        public int measureWaterDepth(int wx, int wz, int surfaceY) {
            if (!loadChunk(wx >> 4, wz >> 4)) {
                return -1;
            }
            if (surfaceY <= minY) {
                return 0;
            }
            int lx = wx & 15;
            int lz = wz & 15;
            return bulkMode
                    ? measureWaterDepthSnapshot(cachedSnapshot, lx, lz, surfaceY)
                    : measureWaterDepthChunk(cachedChunk, lx, lz, surfaceY);
        }

        private int measureWaterDepthSnapshot(ChunkSnapshot snap, int lx, int lz, int surfaceY) {
            int fy = surfaceY - 1;
            int depth = 0;
            while (true) {
                boolean belowFluid = false;
                if (fy >= minY && fy <= maxY) {
                    int secIdx = (fy - minY) >> 4;
                    if (!snap.isSectionEmpty(secIdx)) {
                        belowFluid = hasFluid(snap.getBlockData(lx, fy, lz));
                    }
                }
                depth++;
                fy--;
                if (fy <= minY || !belowFluid) {
                    break;
                }
            }
            return depth;
        }

        private int measureWaterDepthChunk(Chunk chunk, int lx, int lz, int surfaceY) {
            int fy = surfaceY - 1;
            int depth = 0;
            while (true) {
                boolean belowFluid = false;
                if (fy >= minY && fy <= maxY) {
                    Block b = chunk.getBlock(lx, fy, lz);
                    if (!b.getType().isAir()) {
                        belowFluid = hasFluid(b.getBlockData());
                    }
                }
                depth++;
                fy--;
                if (fy <= minY || !belowFluid) {
                    break;
                }
            }
            return depth;
        }
    }

    // -------------------------------------------------------------------------
    // SpigotMapDisplaySyncer instance state
    // -------------------------------------------------------------------------
    private IntBox box;
    private final List<TrackedMap> overlappingMaps = new ArrayList<>();
    private final ColumnSurfaceCache surfaceCache = new ColumnSurfaceCache();
    private final WorldColumnScanner worldScanner = new WorldColumnScanner();

    private final int[] pixelStamp = new int[MAP_SIZE * MAP_SIZE];
    private final int[] dirtyPixelBuf = new int[MAP_SIZE * MAP_SIZE];
    private int currentStamp = 0;

    private final int[] scratchColorCounts = new int[MapPixelMath.MAX_MAP_COLORS];
    private final int[] scratchTouchedColors = new int[MapPixelMath.MAX_MAP_COLORS];
    private final AdaptiveBandPacker bandPacker = new AdaptiveBandPacker();
    private final Map<BlockData, Integer> blockDataColorCache = new HashMap<>(512);

    private boolean initialDiskScanDone = false;
    private long lastScanTick = -RESCAN_INTERVAL_TICKS;
    private volatile int lastPixelsUpdated = 0;
    private volatile long lastSyncNs = 0L;

    SpigotMapDisplaySyncer(IntBox box) {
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

    public List<Integer> getOverlappingMapIds() {
        List<Integer> ids = new ArrayList<>(overlappingMaps.size());
        for (TrackedMap tm : overlappingMaps) {
            ids.add(tm.mapId);
        }
        return ids;
    }

    public int getLastPixelsUpdated() {
        return lastPixelsUpdated;
    }

    public long getLastSyncNs() {
        return lastSyncNs;
    }

    public void updateBox(IntBox newBox) {
        this.box = newBox;
        updateCacheBoundsFromMaps();
    }

    /** Detaches all custom MapRenderers and releases cache memory on region unbind. */
    public void close() {
        for (int i = 0, n = overlappingMaps.size(); i < n; i++) {
            overlappingMaps.get(i).detachRenderer();
        }
        overlappingMaps.clear();
        surfaceCache.clearAll();
        blockDataColorCache.clear();
    }

    /** O(1) pre-filter before {@code Block.getBlockData()} in the flush hot loop. */
    public boolean canSkipBlockDeltaFast(int wx, int wy, int wz) {
        return overlappingMaps.isEmpty() || surfaceCache.canSkipBlockDeltaFast(wx, wy, wz);
    }

    public void maybeRefreshMaps(World world, long serverTick) {
        if (initialDiskScanDone && serverTick - lastScanTick < RESCAN_INTERVAL_TICKS) {
            if (!hasUntrackedHeldMap(world)) {
                return;
            }
            discoverOverlappingMaps(world, false);
            return;
        }
        lastScanTick = serverTick;
        discoverOverlappingMaps(world, !initialDiskScanDone);
        initialDiskScanDone = true;
    }

    private boolean hasUntrackedHeldMap(World world) {
        List<Player> players = world.getPlayers();
        for (int i = 0, n = players.size(); i < n; i++) {
            PlayerInventory inv = players.get(i).getInventory();
            if (isUntrackedMapStack(world, inv.getItemInMainHand())
                    || isUntrackedMapStack(world, inv.getItemInOffHand())) {
                return true;
            }
        }
        return false;
    }

    private boolean isUntrackedMapStack(World world, ItemStack stack) {
        if (stack == null || stack.getType().isAir() || !stack.hasItemMeta()) {
            return false;
        }
        if (!(stack.getItemMeta() instanceof MapMeta mm) || !mm.hasMapView()) {
            return false;
        }
        MapView view = mm.getMapView();
        if (view == null || view.isLocked() || view.getWorld() == null
                || !view.getWorld().getUID().equals(world.getUID())) {
            return false;
        }
        int id = view.getId();
        for (int i = 0, n = overlappingMaps.size(); i < n; i++) {
            if (overlappingMaps.get(i).mapId == id) {
                return false;
            }
        }
        int step = 1 << view.getScale().getValue();
        int ox = MapPixelMath.mapOrigin(view.getCenterX(), step);
        int oz = MapPixelMath.mapOrigin(view.getCenterZ(), step);
        return ox + MAP_SIZE * step - 1 >= box.minX() && ox <= box.maxX()
                && oz + MAP_SIZE * step - 1 >= box.minZ() && oz <= box.maxZ();
    }

    @SuppressWarnings("deprecation")
    public void discoverOverlappingMaps(World world, boolean includeDiskIndex) {
        Set<Integer> candidateIds = new HashSet<>();

        for (int i = 0, n = overlappingMaps.size(); i < n; i++) {
            candidateIds.add(overlappingMaps.get(i).mapId);
        }
        // Covers both ItemFrame and GlowItemFrame (GlowItemFrame extends ItemFrame)
        for (ItemFrame frame : world.getEntitiesByClass(ItemFrame.class)) {
            collectMapId(frame.getItem(), candidateIds);
        }
        for (Player p : world.getPlayers()) {
            for (ItemStack st : p.getInventory().getContents()) {
                collectMapId(st, candidateIds);
            }
        }
        if (includeDiskIndex && world.getWorldFolder() != null) {
            Path dataDir = world.getWorldFolder().toPath().resolve("data");
            Path mcMapsDir = dataDir.resolve("minecraft").resolve("maps");
            if (Files.isDirectory(mcMapsDir)) {
                try (DirectoryStream<Path> ds = Files.newDirectoryStream(mcMapsDir, "*.dat")) {
                    for (Path p : ds) {
                        String fn = p.getFileName().toString();
                        if (fn.endsWith(".dat")) {
                            try {
                                candidateIds.add(Integer.parseInt(fn.substring(0, fn.length() - 4)));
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
                            try {
                                candidateIds.add(Integer.parseInt(fn.substring(4, fn.length() - 4)));
                            } catch (NumberFormatException ignored) {
                            }
                        }
                    }
                } catch (IOException ignored) {
                }
            }
        }

        Map<Integer, TrackedMap> prevById = null;
        if (!overlappingMaps.isEmpty()) {
            prevById = new HashMap<>(overlappingMaps.size() * 2);
            for (int i = 0, n = overlappingMaps.size(); i < n; i++) {
                TrackedMap prev = overlappingMaps.get(i);
                prevById.put(prev.mapId, prev);
            }
        }
        Set<UUID> currentPlayerIds = null;
        List<Player> activePlayers = world.getPlayers();
        if (!activePlayers.isEmpty()) {
            currentPlayerIds = new HashSet<>(activePlayers.size() * 2);
            for (int i = 0, n = activePlayers.size(); i < n; i++) {
                currentPlayerIds.add(activePlayers.get(i).getUniqueId());
            }
        }

        UUID worldUid = world.getUID();
        overlappingMaps.clear();
        Set<Integer> retainedIds = new HashSet<>();

        for (int rawId : candidateIds) {
            MapView view = Bukkit.getMap(rawId);
            if (view == null || view.isLocked() || view.getWorld() == null
                    || !worldUid.equals(view.getWorld().getUID())) {
                continue;
            }
            int step = 1 << view.getScale().getValue();
            int ox = MapPixelMath.mapOrigin(view.getCenterX(), step);
            int oz = MapPixelMath.mapOrigin(view.getCenterZ(), step);
            int maxX = ox + MAP_SIZE * step - 1;
            int maxZ = oz + MAP_SIZE * step - 1;
            if (maxX >= box.minX() && ox <= box.maxX()
                    && maxZ >= box.minZ() && oz <= box.maxZ()) {
                TrackedMap existing = prevById != null ? prevById.get(rawId) : null;
                TrackedMap tm;
                if (existing != null && existing.view == view
                        && existing.step == step
                        && existing.originX == ox
                        && existing.originZ == oz) {
                    tm = existing;
                    retainedIds.add(rawId);
                    if (currentPlayerIds == null) {
                        tm.syncedPlayers.clear();
                    } else {
                        tm.syncedPlayers.retainAll(currentPlayerIds);
                    }
                } else {
                    if (existing != null) {
                        existing.detachRenderer();
                    }
                    tm = new TrackedMap(rawId, view, step, ox, oz);
                }
                overlappingMaps.add(tm);
            }
        }

        if (prevById != null) {
            for (Map.Entry<Integer, TrackedMap> e : prevById.entrySet()) {
                if (!retainedIds.contains(e.getKey())) {
                    e.getValue().detachRenderer();
                }
            }
        }

        updateCacheBoundsFromMaps();

        boolean anyNeedInitialSync = false;
        for (int i = 0, n = overlappingMaps.size(); i < n; i++) {
            if (!overlappingMaps.get(i).initialSyncDone) {
                anyNeedInitialSync = true;
                break;
            }
        }
        if (anyNeedInitialSync) {
            worldScanner.bind(world, true);
            try {
                boolean hasCeiling = world.getEnvironment() == World.Environment.NETHER;
                for (int i = 0, n = overlappingMaps.size(); i < n; i++) {
                    TrackedMap tm = overlappingMaps.get(i);
                    if (!tm.initialSyncDone && !tm.view.isLocked()) {
                        syncSingleMapRegionLocked(world, tm, hasCeiling);
                    }
                }
            } finally {
                worldScanner.unbind();
            }
        }
    }

    private void syncSingleMapRegionLocked(World world, TrackedMap tm, boolean hasCeiling) {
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
            tm.fullCanvasDirty = true;
            updateAndBroadcastPixels(world, tm, count, hasCeiling, true);
        }
        tm.initialSyncDone = true;
    }

    /** Ensures newly joined players receive an initial snapshot for every overlapping map. */
    public void syncNewPlayers(World world) {
        if (overlappingMaps.isEmpty()) {
            return;
        }
        List<Player> players = world.getPlayers();
        int playerCount = players.size();
        if (playerCount == 0) {
            return;
        }
        for (int m = 0, mn = overlappingMaps.size(); m < mn; m++) {
            TrackedMap tm = overlappingMaps.get(m);
            if (tm.view.isLocked()) {
                continue;
            }
            for (int p = 0; p < playerCount; p++) {
                Player sp = players.get(p);
                if (tm.syncedPlayers.add(sp.getUniqueId())) {
                    sp.sendMap(tm.view);
                }
            }
        }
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

    private static void collectMapId(ItemStack stack, Set<Integer> out) {
        if (stack == null || stack.getType().isAir() || !stack.hasItemMeta()) return;
        if (stack.getItemMeta() instanceof MapMeta mm && mm.hasMapView()) {
            MapView v = mm.getMapView();
            if (v != null) out.add(v.getId());
        }
    }

    private int rawMapColorId(BlockData data) {
        if (data == null) return 0;
        Material mat = data.getMaterial();
        if (mat.isAir()) return 0;
        Integer cached = blockDataColorCache.get(data);
        if (cached != null) {
            return cached;
        }
        int rgb = data.getMapColor().asRGB() & 0xFFFFFF;
        int id;
        if (rgb == 0) {
            id = 0;
        } else {
            Integer exact = RGB_TO_MAP_COLOR_ID.get(rgb);
            if (exact != null) {
                id = exact;
            } else {
                id = nearestMapColorId(rgb);
            }
        }
        if (blockDataColorCache.size() > 8192) {
            blockDataColorCache.clear();
        }
        blockDataColorCache.put(data.clone(), id);
        return id;
    }

    @SuppressWarnings("deprecation")
    private static int nearestMapColorId(int rgb) {
        int r = (rgb >>> 16) & 0xFF;
        int g = (rgb >>> 8) & 0xFF;
        int b = rgb & 0xFF;
        byte matched = MapPalette.matchColor(r, g, b);
        int id = (matched & 0xFF) >>> 2;
        return (id >= 0 && id <= MAX_KNOWN_MAP_COLOR_ID) ? id : 0;
    }

    private static boolean hasFluid(BlockData data) {
        if (data == null) return false;
        Material m = data.getMaterial();
        if (m == Material.WATER || m == Material.LAVA
                || m == Material.KELP || m == Material.KELP_PLANT
                || m == Material.SEAGRASS || m == Material.TALL_SEAGRASS
                || m == Material.BUBBLE_COLUMN) {
            return true;
        }
        return data instanceof Waterlogged wl && wl.isWaterlogged();
    }

    private static int effectiveSurfaceColorId(BlockData data, int rawColorId) {
        Material m = data.getMaterial();
        if (m == Material.LAVA) {
            return MapPixelMath.FIRE_COLOR_ID;
        }
        if (hasFluid(data) && !m.isOccluding()) {
            return MapPixelMath.WATER_COLOR_ID;
        }
        return rawColorId;
    }

    /**
     * Incremental O(1) surface update hook called from {@link SpigotRegionEngine}'s
     * block-delta loop. Callers should guard with {@link #canSkipBlockDeltaFast}
     * before reading {@code oldData} to avoid Bukkit {@code BlockData} allocation on
     * underground or out-of-footprint changes.
     */
    public void onBlockChanged(
            World world,
            int wx,
            int wy,
            int wz,
            BlockData oldData,
            BlockData newData
    ) {
        if (overlappingMaps.isEmpty() || surfaceCache.canSkipBlockDeltaFast(wx, wy, wz)) {
            return;
        }
        boolean oldFluid = hasFluid(oldData);
        boolean newFluid = hasFluid(newData);
        int newRawId = rawMapColorId(newData);
        if (oldData != null
                && oldData.getMaterial() == newData.getMaterial()
                && !oldFluid && !newFluid
                && rawMapColorId(oldData) == newRawId) {
            return;
        }
        int newEffId = (newRawId != 0 && newFluid)
                ? effectiveSurfaceColorId(newData, newRawId)
                : newRawId;
        surfaceCache.onBlockDelta(
                wx, wy, wz,
                world.getMinHeight(),
                newRawId,
                newEffId,
                newFluid
        );
    }

    /** Legacy fallback: invalidates and marks column dirty. */
    public void markColumnDirty(int wx, int wz) {
        if (overlappingMaps.isEmpty()) return;
        surfaceCache.invalidateColumn(wx, wz, true);
    }

    /** Invalidates a single column after an external player / WorldEdit edit. */
    public void invalidateColumn(int wx, int wz) {
        if (overlappingMaps.isEmpty()) return;
        surfaceCache.invalidateColumn(wx, wz, true);
    }

    /** Recompute only dirty pixels across overlapping maps and push updates strictly for changed maps. */
    public int flushDirtyPixels(World world) {
        if (!surfaceCache.hasDirtyColumns() || overlappingMaps.isEmpty()) {
            surfaceCache.clearDirtyFlags();
            return 0;
        }
        long t0 = System.nanoTime();
        int totalChanged = 0;

        worldScanner.bind(world, false);
        try {
            boolean hasCeiling = world.getEnvironment() == World.Environment.NETHER;
            for (int m = 0, mn = overlappingMaps.size(); m < mn; m++) {
                TrackedMap tm = overlappingMaps.get(m);
                if (tm.view.isLocked()) continue;
                int dirtyCount = collectDirtyPixelsForMap(tm);
                if (dirtyCount == 0) continue;
                totalChanged += updateAndBroadcastPixels(world, tm, dirtyCount, hasCeiling, false);
            }
        } finally {
            worldScanner.unbind();
            surfaceCache.clearDirtyFlags();
        }

        lastPixelsUpdated = totalChanged;
        lastSyncNs = System.nanoTime() - t0;
        return totalChanged;
    }

    /** Force-recompute every map pixel overlapping this region and push fresh snapshots. */
    public int forceSyncRegionMaps(World world) {
        discoverOverlappingMaps(world, true);
        if (overlappingMaps.isEmpty()) {
            return 0;
        }
        long t0 = System.nanoTime();
        surfaceCache.invalidateBox(box.minX(), box.minZ(), box.maxX(), box.maxZ());
        surfaceCache.clearDirtyFlags();

        int totalChanged = 0;
        worldScanner.bind(world, true);
        try {
            boolean hasCeiling = world.getEnvironment() == World.Environment.NETHER;
            for (int m = 0, mn = overlappingMaps.size(); m < mn; m++) {
                TrackedMap tm = overlappingMaps.get(m);
                if (tm.view.isLocked()) continue;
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
                    tm.fullCanvasDirty = true;
                    totalChanged += updateAndBroadcastPixels(world, tm, count, hasCeiling, true);
                    tm.initialSyncDone = true;
                }
            }
        } finally {
            worldScanner.unbind();
        }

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
                if (bits == 0L) continue;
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
                    if (px < 0 || px >= MAP_SIZE) continue;
                    if (pz >= 0 && pz < MAP_SIZE) {
                        int idx = (pz << 7) | px;
                        if (pixelStamp[idx] != stamp) {
                            pixelStamp[idx] = stamp;
                            dirtyPixelBuf[count++] = idx;
                        }
                    }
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

    private int updateAndBroadcastPixels(
            World world,
            TrackedMap tm,
            int dirtyCount,
            boolean hasCeiling,
            boolean forceBroadcast
    ) {
        byte[] colors = tm.colors;
        boolean[] owned = tm.ownedPixels;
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
                result = surfaceCache.computePixelScale0(ox + px, oz + pz, px, pz, worldScanner);
            } else {
                result = surfaceCache.computePixelScaled(
                        ox + px * step, oz + pz * step, step, px, pz,
                        worldScanner, scratchColorCounts, scratchTouchedColors
                );
            }

            if (result == Integer.MIN_VALUE) {
                continue;
            }

            byte newPacked = (byte) result;
            if (!owned[idx] || colors[idx] != newPacked) {
                owned[idx] = true;
                colors[idx] = newPacked;
                changed++;
                bandPacker.markPixel(px, pz);
            }
        }

        if (changed == 0 && !forceBroadcast) {
            return 0;
        }

        if (!tm.fullCanvasDirty && changed > 0) {
            int bands = bandPacker.packBands();
            int copyCount = Math.min(bands, AdaptiveBandPacker.MAX_PATCHES_PER_TICK);
            tm.pendingBandCount = copyCount;
            for (int b = 0; b < copyCount; b++) {
                tm.pendingMinX[b] = bandPacker.bandMinX[b];
                tm.pendingMaxX[b] = bandPacker.bandMaxX[b];
                tm.pendingMinZ[b] = bandPacker.bandMinZ[b];
                tm.pendingMaxZ[b] = bandPacker.bandMaxZ[b];
            }
        }

        List<Player> players = world.getPlayers();
        int playerCount = players.size();
        for (int p = 0; p < playerCount; p++) {
            Player sp = players.get(p);
            tm.syncedPlayers.add(sp.getUniqueId());
            sp.sendMap(tm.view);
        }
        return changed;
    }
}
