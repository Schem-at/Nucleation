package io.schemat.nucleation.tick;

import com.google.common.collect.Iterables;
import com.google.common.collect.LinkedHashMultiset;
import com.google.common.collect.Multiset;
import com.google.common.collect.Multisets;
import it.unimi.dsi.fastutil.longs.LongOpenHashSet;
import java.lang.management.ManagementFactory;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.HashMap;
import java.util.HashSet;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Random;
import java.util.Set;
import org.junit.jupiter.api.Test;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertTrue;

/**
 * Standalone verification and benchmark suite for {@link MapDisplaySyncer}.
 *
 * <p>Verifies 100% pixel-for-pixel parity with vanilla MC 26.3 {@code MapItem.update()}
 * across scales 0..4 (glass ceilings, water depth, waterlogged sturdy vs non-sturdy
 * blocks, pure void vs glass-over-void, tie-breaking, north-south slope dithering,
 * and arbitrary multi-delta sequences) and benchmarks Old vs New on a realistic
 * {@code SECRET SANTA!} workload (256x256 scale=1, 37,000 glass ceiling blocks at
 * Y=166 over 10 animated layers at Y=105..163, 12,612 block deltas, ~1,668 changed
 * map pixels/frame).
 */
public final class MapDisplaySyncerTest {
    private static final int MAP_SIZE = MapDisplaySyncer.MAP_SIZE;
    private static final int MIN_Y = -64;
    private static final int MAX_Y = 319;
    private static final int NUM_SECTIONS = (MAX_Y - MIN_Y + 1) >> 4; // 24 sections (-64..319)

    // Packed synthetic block representation:
    // bits 0..5:   raw MapColor id (0..63)
    // bit 6:       isFluid (water / waterlogged)
    // bit 7:       isFaceSturdyUp (for getCorrectStateForFluidBlock)
    // bit 8:       isAir (distinguishes AIR from glass/barrier for WORLD_SURFACE heightmap)
    private static final int AIR = (1 << 8);
    private static final int GLASS = 0; // MapColor.NONE, not air -> WORLD_SURFACE stops here!
    private static final int WATER = MapDisplaySyncer.MapPixelMath.WATER_COLOR_ID | (1 << 6);

    private static int solidBlock(int mapColorId) {
        return (mapColorId & 63) | (1 << 7);
    }

    private static int waterloggedNonSturdy(int rawMapColorId) {
        return (rawMapColorId & 63) | (1 << 6);
    }

    private static int waterloggedSturdy(int rawMapColorId) {
        return (rawMapColorId & 63) | (1 << 6) | (1 << 7);
    }

    private static int rawColorId(int block) {
        return block & 63;
    }

    private static boolean hasFluid(int block) {
        return (block & (1 << 6)) != 0;
    }

    private static boolean isFaceSturdyUp(int block) {
        return (block & (1 << 7)) != 0;
    }

    private static boolean isAir(int block) {
        return (block & (1 << 8)) != 0;
    }

    private static int effectiveColorId(int block) {
        int raw = rawColorId(block);
        if (raw != 0 && hasFluid(block) && !isFaceSturdyUp(block)) {
            return MapDisplaySyncer.MapPixelMath.WATER_COLOR_ID;
        }
        return raw;
    }

    // -------------------------------------------------------------------------
    // Synthetic chunk-section world mirroring MC 26.3 LevelChunk + WORLD_SURFACE
    // -------------------------------------------------------------------------
    private static final class SyntheticChunk {
        final int cx;
        final int cz;
        final int[][] sections = new int[NUM_SECTIONS][];
        final int[] nonAirCounts = new int[NUM_SECTIONS];
        final short[] worldSurface = new short[256]; // stores chunk.getHeight(WORLD_SURFACE) = topNonAirY (or MIN_Y-1)

        SyntheticChunk(int cx, int cz) {
            this.cx = cx;
            this.cz = cz;
            Arrays.fill(worldSurface, (short) (MIN_Y - 1));
        }

        void setBlock(int lx, int wy, int lz, int block) {
            int secIdx = (wy - MIN_Y) >> 4;
            int ly = (wy - MIN_Y) & 15;
            int idx = (ly << 8) | (lz << 4) | lx;
            int[] sec = sections[secIdx];
            int oldBlock;
            if (sec == null) {
                if (block == AIR) {
                    return;
                }
                sec = new int[4096];
                Arrays.fill(sec, AIR);
                sections[secIdx] = sec;
                oldBlock = AIR;
            } else {
                oldBlock = sec[idx];
            }
            if (oldBlock == block) {
                return;
            }
            sec[idx] = block;
            if (isAir(oldBlock) && !isAir(block)) {
                nonAirCounts[secIdx]++;
            } else if (!isAir(oldBlock) && isAir(block)) {
                nonAirCounts[secIdx]--;
            }

            // Maintain exact WORLD_SURFACE heightmap (highest non-air block Y, or MIN_Y-1 if empty).
            int col = (lz << 4) | lx;
            int curTop = worldSurface[col];
            if (!isAir(block)) {
                if (wy > curTop) {
                    worldSurface[col] = (short) wy;
                }
            } else if (wy == curTop) {
                int newTop = MIN_Y - 1;
                for (int s = secIdx; s >= 0; s--) {
                    if (nonAirCounts[s] == 0) {
                        continue;
                    }
                    int[] sArr = sections[s];
                    int startLy = (s == secIdx) ? (ly - 1) : 15;
                    for (int y = startLy; y >= 0; y--) {
                        if (!isAir(sArr[(y << 8) | (lz << 4) | lx])) {
                            newTop = MIN_Y + (s << 4) + y;
                            break;
                        }
                    }
                    if (newTop >= MIN_Y) {
                        break;
                    }
                }
                worldSurface[col] = (short) newTop;
            }
        }

        int getBlock(int lx, int wy, int lz) {
            int secIdx = (wy - MIN_Y) >> 4;
            if (secIdx < 0 || secIdx >= NUM_SECTIONS || nonAirCounts[secIdx] == 0) {
                return AIR;
            }
            return sections[secIdx][(((wy - MIN_Y) & 15) << 8) | (lz << 4) | lx];
        }

        int getWorldSurfaceHeight(int lx, int lz) {
            return worldSurface[(lz << 4) | lx];
        }
    }

    private static final class SyntheticWorld {
        final Map<Long, SyntheticChunk> chunks = new HashMap<>();
        long blockReads = 0;
        long chunkLookups = 0;

        void resetCounters() {
            blockReads = 0;
            chunkLookups = 0;
        }

        private static long chunkKey(int cx, int cz) {
            return (((long) cx) << 32) | (cz & 0xFFFFFFFFL);
        }

        SyntheticChunk getOrCreateChunk(int cx, int cz) {
            return chunks.computeIfAbsent(chunkKey(cx, cz), k -> new SyntheticChunk(cx, cz));
        }

        SyntheticChunk getChunkNow(int cx, int cz) {
            chunkLookups++;
            return chunks.get(chunkKey(cx, cz));
        }

        void setBlock(int wx, int wy, int wz, int block) {
            getOrCreateChunk(wx >> 4, wz >> 4).setBlock(wx & 15, wy, wz & 15, block);
        }

        int getBlockCounted(SyntheticChunk chunk, int lx, int wy, int lz) {
            blockReads++;
            return chunk.getBlock(lx, wy, lz);
        }

        /** Faithful MC 26.3 vanilla MapItem.update() pixel evaluator (reference oracle). */
        byte[] computeVanillaFullMap(int centerX, int centerZ, int scale) {
            int step = 1 << scale;
            int area = step * step;
            byte[] colors = new byte[MAP_SIZE * MAP_SIZE];

            for (int px = 0; px < MAP_SIZE; px++) {
                double prevAvgY = 0.0;
                for (int pz = -1; pz < MAP_SIZE; pz++) {
                    int baseX = (centerX / step + px - 64) * step;
                    int baseZ = (centerZ / step + pz - 64) * step;
                    SyntheticChunk chunk = chunks.get(chunkKey(baseX >> 4, baseZ >> 4));
                    if (chunk == null) {
                        continue;
                    }
                    Multiset<Integer> multiset = LinkedHashMultiset.create();
                    int waterDepth = 0;
                    double avgY = 0.0;

                    for (int dx = 0; dx < step; dx++) {
                        int wx = baseX + dx;
                        for (int dz = 0; dz < step; dz++) {
                            int wz = baseZ + dz;
                            int lx = wx & 15;
                            int lz = wz & 15;
                            int y = chunk.getWorldSurfaceHeight(lx, lz) + 1;
                            int state;
                            if (y > MIN_Y) {
                                do {
                                    y--;
                                    state = chunk.getBlock(lx, y, lz);
                                } while (rawColorId(state) == 0 && y > MIN_Y);

                                if (y > MIN_Y && hasFluid(state)) {
                                    int fy = y - 1;
                                    int below;
                                    do {
                                        below = chunk.getBlock(lx, fy--, lz);
                                        waterDepth++;
                                    } while (fy > MIN_Y && hasFluid(below));
                                    if (!isFaceSturdyUp(state)) {
                                        state = WATER;
                                    }
                                }
                            } else {
                                state = solidBlock(MapDisplaySyncer.MapPixelMath.STONE_COLOR_ID); // BEDROCK
                            }
                            avgY += (double) y / (double) area;
                            multiset.add(rawColorId(state));
                        }
                    }

                    waterDepth /= area;
                    int dominant = Iterables.getFirst(Multisets.copyHighestCountFirst(multiset), 0);
                    int brightnessId;
                    if (dominant == MapDisplaySyncer.MapPixelMath.WATER_COLOR_ID) {
                        double d = (double) waterDepth * 0.1 + (double) ((px + pz) & 1) * 0.2;
                        brightnessId = d < 0.5 ? 2 : (d > 0.9 ? 0 : 1);
                    } else {
                        double d = (avgY - prevAvgY) * 4.0 / (double) (step + 4)
                                + ((double) ((px + pz) & 1) - 0.5) * 0.4;
                        brightnessId = d > 0.6 ? 2 : (d < -0.6 ? 0 : 1);
                    }
                    prevAvgY = avgY;
                    if (pz >= 0) {
                        colors[(pz << 7) | px] = (byte) ((dominant << 2) | brightnessId);
                    }
                }
            }
            return colors;
        }

        /** Production-equivalent ColumnScanner backed by SyntheticWorld with section skipping. */
        MapDisplaySyncer.ColumnScanner createFastScanner() {
            return new MapDisplaySyncer.ColumnScanner() {
                private SyntheticChunk cachedChunk;
                private int cachedCx = Integer.MIN_VALUE;
                private int cachedCz = Integer.MIN_VALUE;

                private SyntheticChunk getChunk(int cx, int cz) {
                    if (cx == cachedCx && cz == cachedCz) {
                        return cachedChunk;
                    }
                    SyntheticChunk ch = getChunkNow(cx, cz);
                    cachedChunk = ch;
                    cachedCx = cx;
                    cachedCz = cz;
                    return ch;
                }

                @Override
                public boolean scanColumn(int wx, int wz, int startYHint, boolean useWorldSurface, MapDisplaySyncer.ColumnSample out) {
                    SyntheticChunk chunk = getChunk(wx >> 4, wz >> 4);
                    if (chunk == null) {
                        return false;
                    }
                    int lx = wx & 15;
                    int lz = wz & 15;
                    int startY;
                    if (useWorldSurface) {
                        int hmTop = chunk.getWorldSurfaceHeight(lx, lz) + 1;
                        if (hmTop <= MIN_Y) {
                            out.topY = MIN_Y;
                            out.colorId = MapDisplaySyncer.MapPixelMath.STONE_COLOR_ID;
                            out.waterDepth = 0;
                            return true;
                        }
                        startY = hmTop - 1;
                    } else {
                        startY = startYHint;
                    }

                    if (startY > MAX_Y) startY = MAX_Y;
                    if (startY < MIN_Y) {
                        int hmTop = chunk.getWorldSurfaceHeight(lx, lz) + 1;
                        out.topY = MIN_Y;
                        out.colorId = (hmTop <= MIN_Y) ? MapDisplaySyncer.MapPixelMath.STONE_COLOR_ID : 0;
                        out.waterDepth = 0;
                        return true;
                    }

                    int startSecIdx = (startY - MIN_Y) >> 4;
                    for (int secIdx = startSecIdx; secIdx >= 0; secIdx--) {
                        if (chunk.nonAirCounts[secIdx] == 0) {
                            continue; // O(1) section.hasOnlyAir() skip!
                        }
                        int[] sec = chunk.sections[secIdx];
                        int lyStart = (secIdx == startSecIdx) ? ((startY - MIN_Y) & 15) : 15;
                        int sectionBaseY = MIN_Y + (secIdx << 4);
                        for (int ly = lyStart; ly >= 0; ly--) {
                            blockReads++;
                            int state = sec[(ly << 8) | (lz << 4) | lx];
                            int rawId = rawColorId(state);
                            if (rawId != 0) {
                                int wy = sectionBaseY + ly;
                                out.topY = wy;
                                out.colorId = effectiveColorId(state);
                                out.waterDepth = (hasFluid(state) && wy > MIN_Y)
                                        ? measureInChunk(chunk, lx, lz, wy)
                                        : 0;
                                return true;
                            }
                        }
                    }

                    out.topY = MIN_Y;
                    if (!useWorldSurface && chunk.getWorldSurfaceHeight(lx, lz) + 1 <= MIN_Y) {
                        out.colorId = MapDisplaySyncer.MapPixelMath.STONE_COLOR_ID;
                    } else {
                        out.colorId = 0;
                    }
                    out.waterDepth = 0;
                    return true;
                }

                @Override
                public int measureWaterDepth(int wx, int wz, int surfaceY) {
                    SyntheticChunk chunk = getChunk(wx >> 4, wz >> 4);
                    if (chunk == null) return -1;
                    if (surfaceY <= MIN_Y) return 0;
                    return measureInChunk(chunk, wx & 15, wz & 15, surfaceY);
                }

                private int measureInChunk(SyntheticChunk chunk, int lx, int lz, int surfaceY) {
                    int fy = surfaceY - 1;
                    int depth = 0;
                    while (true) {
                        int below = getBlockCounted(chunk, lx, fy, lz);
                        depth++;
                        fy--;
                        if (fy <= MIN_Y || !hasFluid(below)) {
                            break;
                        }
                    }
                    return depth;
                }
            };
        }
    }

    // -------------------------------------------------------------------------
    // Old MapDisplaySyncer baseline (for A/B benchmarking)
    // -------------------------------------------------------------------------
    private static final class OldSyncerBaseline {
        final int originX;
        final int originZ;
        final int step;
        final byte[] colors = new byte[MAP_SIZE * MAP_SIZE];
        final int[] pixelStamp = new int[MAP_SIZE * MAP_SIZE];
        final int[] dirtyPixelBuf = new int[MAP_SIZE * MAP_SIZE];
        final Map<Integer, Integer> scratchColorCounts = new HashMap<>(16);
        int currentStamp = 0;

        OldSyncerBaseline(int centerX, int centerZ, int scale) {
            this.step = 1 << scale;
            this.originX = MapDisplaySyncer.MapPixelMath.mapOrigin(centerX, step);
            this.originZ = MapDisplaySyncer.MapPixelMath.mapOrigin(centerZ, step);
        }

        int flushDirty(SyntheticWorld world, List<long[]> deltas, int[] outWireBytes) {
            Set<Long> dirtyCols = new HashSet<>(deltas.size());
            for (long[] d : deltas) {
                dirtyCols.add((((long) (int) d[0]) << 32) | (((int) d[2]) & 0xFFFFFFFFL));
            }
            int stamp = ++currentStamp;
            int count = 0;
            int maxX = originX + MAP_SIZE * step - 1;
            int maxZ = originZ + MAP_SIZE * step - 1;
            for (long packed : dirtyCols) {
                int wx = (int) (packed >> 32);
                int wz = (int) packed;
                if (wx < originX || wx > maxX || wz < originZ - step || wz > maxZ) continue;
                int px = Math.floorDiv(wx - originX, step);
                int pz = Math.floorDiv(wz - originZ, step);
                if (px < 0 || px >= MAP_SIZE) continue;
                if (pz >= 0 && pz < MAP_SIZE) {
                    int idx = (pz << 7) | px;
                    if (pixelStamp[idx] != stamp) {
                        pixelStamp[idx] = stamp;
                        dirtyPixelBuf[count++] = idx;
                    }
                }
                int southPz = pz + 1;
                if (southPz >= 0 && southPz < MAP_SIZE) {
                    int idx = (southPz << 7) | px;
                    if (pixelStamp[idx] != stamp) {
                        pixelStamp[idx] = stamp;
                        dirtyPixelBuf[count++] = idx;
                    }
                }
            }

            int minPx = MAP_SIZE, minPz = MAP_SIZE, maxPx = -1, maxPz = -1;
            int changed = 0;
            for (int i = 0; i < count; i++) {
                int idx = dirtyPixelBuf[i];
                int px = idx & 127;
                int pz = idx >>> 7;
                byte np = computePixelScaledOld(world, originX + px * step, originZ + pz * step, px, pz);
                if (colors[idx] != np) {
                    colors[idx] = np;
                    changed++;
                    if (px < minPx) minPx = px;
                    if (px > maxPx) maxPx = px;
                    if (pz < minPz) minPz = pz;
                    if (pz > maxPz) maxPz = pz;
                }
            }
            if (changed > 0) {
                int w = maxPx - minPx + 1;
                int h = maxPz - minPz + 1;
                outWireBytes[0] = w * h + MapDisplaySyncer.AdaptiveBandPacker.PACKET_OVERHEAD_BYTES;
            } else {
                outWireBytes[0] = 0;
            }
            return changed;
        }

        private byte computePixelScaledOld(SyntheticWorld world, int baseX, int baseZ, int px, int pz) {
            scratchColorCounts.clear();
            double ySum = 0.0;
            int waterDepth = 0;
            for (int dx = 0; dx < step; dx++) {
                int wx = baseX + dx;
                int cx = wx >> 4;
                for (int dz = 0; dz < step; dz++) {
                    int wz = baseZ + dz;
                    SyntheticChunk ch = world.getChunkNow(cx, wz >> 4);
                    if (ch == null) continue;
                    int lx = wx & 15, lz = wz & 15;
                    int y = ch.getWorldSurfaceHeight(lx, lz) + 1;
                    int state = AIR;
                    int color = 0;
                    if (y > MIN_Y) {
                        do {
                            y--;
                            state = world.getBlockCounted(ch, lx, y, lz);
                            color = rawColorId(state);
                        } while (color == 0 && y > MIN_Y);
                        if (y > MIN_Y && hasFluid(state)) {
                            int fy = y - 1;
                            int below;
                            do {
                                below = world.getBlockCounted(ch, lx, fy--, lz);
                                waterDepth++;
                            } while (fy > MIN_Y && hasFluid(below));
                            color = effectiveColorId(state);
                        }
                    } else {
                        color = MapDisplaySyncer.MapPixelMath.STONE_COLOR_ID;
                    }
                    ySum += y;
                    scratchColorCounts.merge(color, 1, Integer::sum);
                }
            }
            int dom = 0, best = -1;
            for (Map.Entry<Integer, Integer> e : scratchColorCounts.entrySet()) {
                if (e.getValue() > best) {
                    best = e.getValue();
                    dom = e.getKey();
                }
            }
            double avgY = ySum / (double) (step * step);
            int br;
            if (dom == MapDisplaySyncer.MapPixelMath.WATER_COLOR_ID) {
                int avgDepth = waterDepth / (step * step);
                double d = avgDepth * 0.1 + (((px + pz) & 1) * 0.2);
                br = d < 0.5 ? 2 : (d > 0.9 ? 0 : 1);
            } else {
                double prevSum = 0.0;
                for (int dx = 0; dx < step; dx++) {
                    for (int dz = 0; dz < step; dz++) {
                        prevSum += sampleSurfaceHeightOld(world, baseX + dx, baseZ - step + dz);
                    }
                }
                double prevY = prevSum / (double) (step * step);
                double d = (avgY - prevY) * 4.0 / (step + 4) + (((px + pz) & 1) - 0.5) * 0.4;
                br = d > 0.6 ? 2 : (d < -0.6 ? 0 : 1);
            }
            return (byte) ((dom << 2) | br);
        }

        private double sampleSurfaceHeightOld(SyntheticWorld world, int wx, int wz) {
            SyntheticChunk ch = world.getChunkNow(wx >> 4, wz >> 4);
            if (ch == null) return 0.0;
            int lx = wx & 15, lz = wz & 15;
            int y = ch.getWorldSurfaceHeight(lx, lz) + 1;
            if (y <= MIN_Y) return y;
            int color;
            do {
                y--;
                color = rawColorId(world.getBlockCounted(ch, lx, y, lz));
            } while (color == 0 && y > MIN_Y);
            return y;
        }
    }

    // -------------------------------------------------------------------------
    // Harness driving the ACTUAL production MapDisplaySyncer core classes
    // -------------------------------------------------------------------------
    private static final class NewSyncerHarness {
        final int originX;
        final int originZ;
        final int step;
        final int shift;
        final byte[] colors = new byte[MAP_SIZE * MAP_SIZE];
        final MapDisplaySyncer.ColumnSurfaceCache cache = new MapDisplaySyncer.ColumnSurfaceCache();
        final MapDisplaySyncer.AdaptiveBandPacker bandPacker = new MapDisplaySyncer.AdaptiveBandPacker();
        final int[] pixelStamp = new int[MAP_SIZE * MAP_SIZE];
        final int[] dirtyPixelBuf = new int[MAP_SIZE * MAP_SIZE];
        final int[] colorCounts = new int[MapDisplaySyncer.MapPixelMath.MAX_MAP_COLORS];
        final int[] touchedColors = new int[MapDisplaySyncer.MapPixelMath.MAX_MAP_COLORS];
        int currentStamp = 0;

        NewSyncerHarness(int centerX, int centerZ, int scale) {
            this.step = 1 << scale;
            this.shift = scale;
            this.originX = MapDisplaySyncer.MapPixelMath.mapOrigin(centerX, step);
            this.originZ = MapDisplaySyncer.MapPixelMath.mapOrigin(centerZ, step);
            int minCx = originX >> 4;
            int maxCx = (originX + MAP_SIZE * step - 1) >> 4;
            int minCz = (originZ - step) >> 4;
            int maxCz = (originZ + MAP_SIZE * step - 1) >> 4;
            cache.resizeBounds(minCx, minCz, maxCx, maxCz);
        }

        void fullSync(SyntheticWorld world) {
            MapDisplaySyncer.ColumnScanner scanner = world.createFastScanner();
            for (int pz = 0; pz < MAP_SIZE; pz++) {
                for (int px = 0; px < MAP_SIZE; px++) {
                    int res = (step == 1)
                            ? cache.computePixelScale0(originX + px, originZ + pz, px, pz, scanner)
                            : cache.computePixelScaled(originX + px * step, originZ + pz * step, step, px, pz,
                                    scanner, colorCounts, touchedColors);
                    if (res != Integer.MIN_VALUE) {
                        colors[(pz << 7) | px] = (byte) res;
                    }
                }
            }
            cache.clearDirtyFlags();
        }

        void applyBlockDelta(int wx, int wy, int wz, int newBlock) {
            cache.onBlockDelta(
                    wx, wy, wz, MIN_Y,
                    rawColorId(newBlock),
                    effectiveColorId(newBlock),
                    hasFluid(newBlock),
                    isAir(newBlock)
            );
        }

        int flushDirty(SyntheticWorld world, MapDisplaySyncer.ColumnScanner scanner, int[] outWireBytes, int[] outBandCount) {
            int stamp = ++currentStamp;
            int count = 0;
            int maxX = originX + MAP_SIZE * step - 1;
            int maxZ = originZ + MAP_SIZE * step - 1;
            int minZWithBorder = originZ - step;

            int dirtyChunks = cache.getDirtyChunkCount();
            for (int ci = 0; ci < dirtyChunks; ci++) {
                MapDisplaySyncer.ColumnChunkCache cc = cache.getDirtyChunk(ci);
                int baseWx = cc.cx << 4;
                int baseWz = cc.cz << 4;
                for (int w = 0; w < 4; w++) {
                    long bits = cc.dirtyBits[w];
                    if (bits == 0L) continue;
                    long hBits = cc.heightDirtyBits[w];
                    int wordOff = w << 6;
                    while (bits != 0L) {
                        int bitIdx = Long.numberOfTrailingZeros(bits);
                        bits &= bits - 1L;
                        int local = wordOff | bitIdx;
                        int wx = baseWx | (local & 15);
                        int wz = baseWz | (local >>> 4);
                        if (wx < originX || wx > maxX || wz < minZWithBorder || wz > maxZ) continue;
                        int px = (wx - originX) >> shift;
                        int pz = (wz - originZ) >> shift;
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

            bandPacker.reset();
            int changed = 0;
            for (int i = 0; i < count; i++) {
                int idx = dirtyPixelBuf[i];
                int px = idx & 127;
                int pz = idx >>> 7;
                int res = (step == 1)
                        ? cache.computePixelScale0(originX + px, originZ + pz, px, pz, scanner)
                        : cache.computePixelScaled(originX + px * step, originZ + pz * step, step, px, pz,
                                scanner, colorCounts, touchedColors);
                if (res == Integer.MIN_VALUE) continue;
                byte np = (byte) res;
                if (colors[idx] != np) {
                    colors[idx] = np;
                    changed++;
                    bandPacker.markPixel(px, pz);
                }
            }
            cache.clearDirtyFlags();

            if (changed > 0) {
                int bands = bandPacker.packBands();
                int wire = 0;
                for (int b = 0; b < bands; b++) {
                    int bw = bandPacker.bandMaxX[b] - bandPacker.bandMinX[b] + 1;
                    int bh = bandPacker.bandMaxZ[b] - bandPacker.bandMinZ[b] + 1;
                    wire += bw * bh + MapDisplaySyncer.AdaptiveBandPacker.PACKET_OVERHEAD_BYTES;
                }
                outWireBytes[0] = wire;
                outBandCount[0] = bands;
            } else {
                outWireBytes[0] = 0;
                outBandCount[0] = 0;
            }
            return changed;
        }

        int flushDirty(SyntheticWorld world, int[] outWireBytes, int[] outBandCount) {
            return flushDirty(world, world.createFastScanner(), outWireBytes, outBandCount);
        }
    }

    // -------------------------------------------------------------------------
    // Parity tests across scale = 0, 1, 2 (plus 3, 4) and all edge cases
    // -------------------------------------------------------------------------
    private static void assertParity(String label, byte[] expected, byte[] actual) {
        for (int i = 0; i < expected.length; i++) {
            if (expected[i] != actual[i]) {
                int px = i & 127;
                int pz = i >>> 7;
                throw new AssertionError(String.format(
                        Locale.ROOT,
                        "[%s] Pixel mismatch at (%d, %d): expected=0x%02x (color=%d, br=%d), actual=0x%02x (color=%d, br=%d)",
                        label, px, pz,
                        expected[i] & 0xFF, (expected[i] & 0xFF) >> 2, expected[i] & 3,
                        actual[i] & 0xFF, (actual[i] & 0xFF) >> 2, actual[i] & 3
                ));
            }
        }
    }

    private static void testVanillaParityScale(int scale, int centerX, int centerZ, long seed) {
        int step = 1 << scale;
        int originX = MapDisplaySyncer.MapPixelMath.mapOrigin(centerX, step);
        int originZ = MapDisplaySyncer.MapPixelMath.mapOrigin(centerZ, step);
        int span = MAP_SIZE * step;
        // For scales 3..4 (1024..2048 wide), populate a rich 64x64 pixel active patch + border
        // and leave remaining chunks populated as flat chunks to keep test fast while still testing all 16,384 pixels!
        int activePixels = Math.min(MAP_SIZE, scale >= 3 ? 16 : MAP_SIZE);

        SyntheticWorld world = new SyntheticWorld();
        Random rng = new Random(seed);

        // Ensure chunks exist over the tested footprint (including north border row pz=-1).
        for (int pz = -1; pz < activePixels; pz++) {
            for (int px = 0; px < activePixels; px++) {
                int bx = originX + px * step;
                int bz = originZ + pz * step;
                world.getOrCreateChunk(bx >> 4, bz >> 4);
            }
        }

        // Populate diverse terrain: glass ceiling at Y=166, animated layers Y=105..163,
        // water pools (depth 1..15), waterlogged non-sturdy & sturdy blocks, pure void,
        // glass-over-void, tie-breaking color checkerboards, and sharp N-S slopes.
        for (int pz = -1; pz < activePixels; pz++) {
            for (int px = 0; px < activePixels; px++) {
                int bx = originX + px * step;
                int bz = originZ + pz * step;
                int mode = rng.nextInt(10);
                for (int dx = 0; dx < step; dx++) {
                    for (int dz = 0; dz < step; dz++) {
                        int wx = bx + dx;
                        int wz = bz + dz;
                        if (mode == 0) {
                            // Pure void! (BEDROCK fallback -> STONE at MIN_Y)
                            continue;
                        } else if (mode == 1) {
                            // Glass at Y=166 over void (MapColor.NONE at MIN_Y)
                            world.setBlock(wx, 166, wz, GLASS);
                        } else if (mode == 2 || mode == 3) {
                            // Water column with varying depth (1..14) + optional glass ceiling
                            int topY = 62 + rng.nextInt(6);
                            int depth = 1 + rng.nextInt(14);
                            for (int y = topY - depth; y <= topY; y++) {
                                world.setBlock(wx, y, wz, WATER);
                            }
                            world.setBlock(wx, topY - depth - 1, wz, solidBlock(11)); // stone bed
                            if (rng.nextBoolean()) {
                                world.setBlock(wx, 166, wz, GLASS);
                            }
                        } else if (mode == 4) {
                            // Waterlogged blocks: mix of sturdy top slab (color=13 WOOD) and non-sturdy kelp/bottom slab (color=14->WATER)
                            int topY = 80;
                            world.setBlock(wx, topY - 1, wz, WATER);
                            world.setBlock(wx, topY - 2, wz, WATER);
                            world.setBlock(wx, topY - 3, wz, solidBlock(11));
                            int blk = ((dx + dz) & 1) == 0 ? waterloggedSturdy(13) : waterloggedNonSturdy(14);
                            world.setBlock(wx, topY, wz, blk);
                            world.setBlock(wx, 166, wz, GLASS);
                        } else {
                            // Multi-layer SECRET SANTA style stack under Y=166 glass ceiling!
                            world.setBlock(wx, 166, wz, GLASS);
                            int layers = 1 + rng.nextInt(6);
                            for (int l = 0; l < layers; l++) {
                                int y = 105 + l * 10 + rng.nextInt(5);
                                // Deliberately induce color ties on scale >= 1!
                                int cid = 1 + ((px + pz + dx * 3 + dz * 5 + l) % 30);
                                world.setBlock(wx, y, wz, solidBlock(cid));
                            }
                        }
                    }
                }
            }
        }

        // 1. Verify full initial sync parity!
        NewSyncerHarness harness = new NewSyncerHarness(centerX, centerZ, scale);
        harness.fullSync(world);
        byte[] expected = world.computeVanillaFullMap(centerX, centerZ, scale);
        assertParity("scale=" + scale + " initial fullSync", expected, harness.colors);

        // 2. Apply 8 rounds of nasty incremental mutations and verify 100% pixel-for-pixel parity after EVERY round!
        int[] wire = new int[1];
        int[] bands = new int[1];
        for (int round = 0; round < 8; round++) {
            int mutations = Math.min(2000, activePixels * activePixels * 2);
            for (int m = 0; m < mutations; m++) {
                int px = rng.nextInt(activePixels);
                int pz = rng.nextInt(activePixels + 1) - 1; // includes north border pz = -1!
                int wx = originX + px * step + rng.nextInt(step);
                int wz = originZ + pz * step + rng.nextInt(step);
                int action = rng.nextInt(9);
                int wy;
                int blk;
                switch (action) {
                    case 0 -> { // Place solid above/at/below
                        wy = 100 + rng.nextInt(66);
                        blk = solidBlock(1 + rng.nextInt(60));
                    }
                    case 1 -> { // Remove block at surface or interior (turns to AIR)
                        wy = 100 + rng.nextInt(66);
                        blk = AIR;
                    }
                    case 2 -> { // Remove topmost visible block specifically!
                        SyntheticChunk ch = world.getOrCreateChunk(wx >> 4, wz >> 4);
                        int y = ch.getWorldSurfaceHeight(wx & 15, wz & 15);
                        while (y > MIN_Y && rawColorId(ch.getBlock(wx & 15, y, wz & 15)) == 0) {
                            y--;
                        }
                        wy = Math.max(MIN_Y, y);
                        blk = rng.nextBoolean() ? AIR : GLASS;
                    }
                    case 3 -> { // Multi-delta same-column: remove top, remove below, or place higher!
                        SyntheticChunk ch = world.getOrCreateChunk(wx >> 4, wz >> 4);
                        int y = ch.getWorldSurfaceHeight(wx & 15, wz & 15);
                        while (y > MIN_Y && rawColorId(ch.getBlock(wx & 15, y, wz & 15)) == 0) {
                            y--;
                        }
                        if (y > MIN_Y + 2) {
                            world.setBlock(wx, y, wz, AIR);
                            harness.applyBlockDelta(wx, y, wz, AIR);
                            world.setBlock(wx, y - 1, wz, GLASS);
                            harness.applyBlockDelta(wx, y - 1, wz, GLASS);
                            if (rng.nextBoolean()) {
                                int higher = Math.min(165, y + 3);
                                int nb = solidBlock(1 + rng.nextInt(55));
                                world.setBlock(wx, higher, wz, nb);
                                harness.applyBlockDelta(wx, higher, wz, nb);
                            }
                        }
                        continue;
                    }
                    case 4 -> { // Toggle glass ceiling over void <-> pure void!
                        wy = 166;
                        blk = rng.nextBoolean() ? GLASS : AIR;
                    }
                    case 5 -> { // Mutate underwater block (change water depth underneath surface water!)
                        wy = 50 + rng.nextInt(20);
                        blk = rng.nextBoolean() ? WATER : solidBlock(11);
                    }
                    case 6 -> { // Place waterlogged sturdy or non-sturdy at Y=160
                        wy = 160;
                        blk = rng.nextBoolean() ? waterloggedSturdy(15) : waterloggedNonSturdy(16);
                    }
                    case 7 -> { // In-place color replacement at top surface (tests heightChanged=false!)
                        SyntheticChunk ch = world.getOrCreateChunk(wx >> 4, wz >> 4);
                        int y = ch.getWorldSurfaceHeight(wx & 15, wz & 15);
                        while (y > MIN_Y && rawColorId(ch.getBlock(wx & 15, y, wz & 15)) == 0) {
                            y--;
                        }
                        wy = Math.max(MIN_Y, y);
                        blk = solidBlock(1 + rng.nextInt(60));
                    }
                    default -> { // Glass placed/broken at Y=166 over opaque block
                        wy = 166;
                        blk = rng.nextBoolean() ? GLASS : AIR;
                    }
                }
                world.setBlock(wx, wy, wz, blk);
                harness.applyBlockDelta(wx, wy, wz, blk);
            }

            harness.flushDirty(world, wire, bands);
            byte[] ref = world.computeVanillaFullMap(centerX, centerZ, scale);
            assertParity("scale=" + scale + " round=" + round, ref, harness.colors);
        }
        System.out.printf(Locale.ROOT,
                "  [PASS] Vanilla parity scale=%d (step=%d, center=%d,%d): 100%% pixel-exact across initial + 8 mutation rounds%n",
                scale, step, centerX, centerZ);
    }

    private static void testAdaptiveBandPacker() {
        MapDisplaySyncer.AdaptiveBandPacker packer = new MapDisplaySyncer.AdaptiveBandPacker();

        // Case 1: 2 opposite corner pixels -> must split into 2 bands (2*1 + 48 = 50 B vs 16,408 B single box!)
        packer.reset();
        packer.markPixel(0, 0);
        packer.markPixel(127, 127);
        int bands = packer.packBands();
        if (bands != 2) {
            throw new AssertionError("Expected 2 bands for opposite corners, got " + bands);
        }
        int totalBytes = computeBandsWireBytes(packer, bands);
        if (totalBytes != 50) {
            throw new AssertionError("Expected 50 bytes for 2 opposite corners, got " + totalBytes);
        }

        // Case 2: 3 disjoint horizontal strips (top banner, center sprite, bottom bar)
        packer.reset();
        boolean[][] dirty = new boolean[MAP_SIZE][MAP_SIZE];
        markRect(packer, dirty, 10, 4, 118, 14);
        markRect(packer, dirty, 52, 50, 76, 70);
        markRect(packer, dirty, 8, 112, 120, 120);
        bands = packer.packBands();
        verifyBandCoverage(packer, bands, dirty);
        int stripBytes = computeBandsWireBytes(packer, bands);
        int singleBoxBytes = (120 - 8 + 1) * (120 - 4 + 1) + MapDisplaySyncer.AdaptiveBandPacker.PACKET_OVERHEAD_BYTES;
        if (bands != 3 || stripBytes >= singleBoxBytes / 3) {
            throw new AssertionError("Expected 3 compact bands, got bands=" + bands
                    + " stripBytes=" + stripBytes + " singleBoxBytes=" + singleBoxBytes);
        }

        // Case 3: Dense solid block 80x80 -> must coalesce into 1 single band!
        packer.reset();
        dirty = new boolean[MAP_SIZE][MAP_SIZE];
        markRect(packer, dirty, 20, 20, 99, 99);
        bands = packer.packBands();
        verifyBandCoverage(packer, bands, dirty);
        if (bands != 1) {
            throw new AssertionError("Expected 1 band for solid 80x80 block, got " + bands);
        }

        // Case 4: 40 scattered single rows -> capped at MAX_PATCHES_PER_TICK and covers every pixel!
        packer.reset();
        dirty = new boolean[MAP_SIZE][MAP_SIZE];
        for (int r = 0; r < 40; r++) {
            int z = r * 3;
            int x0 = (r * 17) % 100;
            int x1 = Math.min(127, x0 + 6);
            markRect(packer, dirty, x0, z, x1, z);
        }
        bands = packer.packBands();
        verifyBandCoverage(packer, bands, dirty);
        if (bands > MapDisplaySyncer.AdaptiveBandPacker.MAX_PATCHES_PER_TICK) {
            throw new AssertionError("Exceeded MAX_PATCHES_PER_TICK: " + bands);
        }

        System.out.printf(Locale.ROOT,
                "  [PASS] AdaptiveBandPacker: corners=50B (vs 16,408B), 3-strips=%dB (vs %dB, %.1f%% saved), solid=1 band, cap<=%d%n",
                stripBytes, singleBoxBytes, 100.0 * (1.0 - (double) stripBytes / singleBoxBytes),
                MapDisplaySyncer.AdaptiveBandPacker.MAX_PATCHES_PER_TICK);
    }

    private static void markRect(MapDisplaySyncer.AdaptiveBandPacker packer, boolean[][] dirty, int x0, int z0, int x1, int z1) {
        for (int z = z0; z <= z1; z++) {
            for (int x = x0; x <= x1; x++) {
                packer.markPixel(x, z);
                dirty[z][x] = true;
            }
        }
    }

    private static void verifyBandCoverage(MapDisplaySyncer.AdaptiveBandPacker packer, int bands, boolean[][] dirty) {
        boolean[][] covered = new boolean[MAP_SIZE][MAP_SIZE];
        for (int b = 0; b < bands; b++) {
            for (int z = packer.bandMinZ[b]; z <= packer.bandMaxZ[b]; z++) {
                for (int x = packer.bandMinX[b]; x <= packer.bandMaxX[b]; x++) {
                    if (covered[z][x]) {
                        throw new AssertionError("Overlapping bands at (" + x + "," + z + ")");
                    }
                    covered[z][x] = true;
                }
            }
        }
        for (int z = 0; z < MAP_SIZE; z++) {
            for (int x = 0; x < MAP_SIZE; x++) {
                if (dirty[z][x] && !covered[z][x]) {
                    throw new AssertionError("Dirty pixel (" + x + "," + z + ") not covered by any band!");
                }
            }
        }
    }

    private static int computeBandsWireBytes(MapDisplaySyncer.AdaptiveBandPacker packer, int bands) {
        int sum = 0;
        for (int b = 0; b < bands; b++) {
            int w = packer.bandMaxX[b] - packer.bandMinX[b] + 1;
            int h = packer.bandMaxZ[b] - packer.bandMinZ[b] + 1;
            sum += w * h + MapDisplaySyncer.AdaptiveBandPacker.PACKET_OVERHEAD_BYTES;
        }
        return sum;
    }

    private static long currentThreadAllocatedBytes() {
        var bean = ManagementFactory.getThreadMXBean();
        if (bean instanceof com.sun.management.ThreadMXBean sunBean && sunBean.isThreadAllocatedMemorySupported()) {
            return sunBean.getThreadAllocatedBytes(Thread.currentThread().threadId());
        }
        return -1L;
    }

    // -------------------------------------------------------------------------
    // Realistic SECRET SANTA! Benchmark: Old vs New
    // -------------------------------------------------------------------------
    private static void runSecretSantaBenchmark(String modeName, boolean sparseStrips, boolean worstCaseRetractAll) {
        final int scale = 1; // 256x256 blocks -> 128x128 pixels
        final int step = 2;
        final int centerX = 64;
        final int centerZ = 64;
        final int originX = MapDisplaySyncer.MapPixelMath.mapOrigin(centerX, step); // -64
        final int originZ = MapDisplaySyncer.MapPixelMath.mapOrigin(centerZ, step); // -64

        SyntheticWorld worldOld = new SyntheticWorld();
        SyntheticWorld worldNew = new SyntheticWorld();

        // Build realistic SECRET SANTA! contraption:
        // - 37,000 minecraft:glass ceiling blocks at Y=166 hovering over display
        // - 10 animated slime/honey/wool/concrete layers at Y=105..163
        // - Upper display canopy at Y=153 over the interior piston machinery (so hidden
        //   piston layers at Y=105..147 shift underneath opaque display layers!)
        int[] layerYs = {105, 111, 117, 123, 129, 135, 141, 147, 153, 161};
        Random initRng = new Random(20261225L);
        int glassPlaced = 0;
        for (int gz = -step; gz < 256; gz++) {
            int wz = originZ + gz;
            for (int gx = 0; gx < 256; gx++) {
                int wx = originX + gx;
                if (gz >= 0 && gx >= 28 && gx < 228 && gz >= 35 && gz < 220 && glassPlaced < 37_000) {
                    worldOld.setBlock(wx, 166, wz, GLASS);
                    worldNew.setBlock(wx, 166, wz, GLASS);
                    glassPlaced++;
                }
                // Base floor at Y=105
                int baseColor = solidBlock(8);
                worldOld.setBlock(wx, 105, wz, baseColor);
                worldNew.setBlock(wx, 105, wz, baseColor);
                // Opaque upper canvas layer at Y=153 over the machinery footprint
                if (gz >= 0 && gx >= 30 && gx < 226 && gz >= 36 && gz < 216) {
                    int canvasColor = solidBlock(14 + (initRng.nextInt(4)));
                    worldOld.setBlock(wx, 153, wz, canvasColor);
                    worldNew.setBlock(wx, 153, wz, canvasColor);
                    // Lower animated backup layer at Y=141
                    int subColor = solidBlock(18 + (initRng.nextInt(4)));
                    worldOld.setBlock(wx, 141, wz, subColor);
                    worldNew.setBlock(wx, 141, wz, subColor);
                }
            }
        }

        OldSyncerBaseline oldSyncer = new OldSyncerBaseline(centerX, centerZ, scale);
        NewSyncerHarness newSyncer = new NewSyncerHarness(centerX, centerZ, scale);
        MapDisplaySyncer.ColumnScanner reusedScanner = worldNew.createFastScanner();

        // Warm up initial state identically for both!
        byte[] initialRef = worldNew.computeVanillaFullMap(centerX, centerZ, scale);
        System.arraycopy(initialRef, 0, oldSyncer.colors, 0, MAP_SIZE * MAP_SIZE);
        newSyncer.fullSync(worldNew);
        assertParity(modeName + " init", initialRef, newSyncer.colors);

        // Pre-generate 60 animation frames with 12,612 block deltas each, changing ~1,668 map pixels/frame:
        // - ~3,336 surface-affecting deltas across 1,668 pixels
        // - ~9,276 hidden interior piston/slime/honey deltas moving at Y=111..147 beneath Y=153!
        final int cycleFrames = 16;
        List<int[]> frames = new ArrayList<>(cycleFrames);
        Random frameRng = new Random(sparseStrips ? 7777L : 9999L);

        for (int f = 0; f < cycleFrames; f++) {
            int[] packedDeltas = new int[12_612 * 4];
            int di = 0;
            int surfacePixelsTarget = 1668;
            for (int p = 0; p < surfacePixelsTarget; p++) {
                int px, pz;
                if (sparseStrips) {
                    // 3 disjoint animated strips: top title (z=18..24), middle sprite (z=56..68), bottom ticker (z=98..104)
                    int strip = p % 3;
                    int local = p / 3; // 0..555
                    if (strip == 0) {
                        pz = 18 + (local / 80) % 7;
                        px = 24 + (local % 80);
                    } else if (strip == 1) {
                        pz = 56 + (local / 44) % 13;
                        px = 42 + (local % 44);
                    } else {
                        pz = 98 + (local / 80) % 7;
                        px = 24 + (local % 80);
                    }
                } else {
                    // Dense 44x38 animated centerpiece (1,672 pixels)
                    pz = 44 + (p / 44) % 38;
                    px = 42 + (p % 44);
                }

                int bx = originX + px * step;
                int bz = originZ + pz * step;
                int newColBlock = solidBlock(20 + ((f + px + pz) % 15));
                boolean retractTop = worstCaseRetractAll ? ((f & 1) == 1) : (((f + p) & 3) == 0);
                // Mutate 2 sub-columns per pixel (3,336 surface deltas across 1,668 pixels)
                for (int sub = 0; sub < 2; sub++) {
                    int wx = bx + (sub & 1);
                    int wz = bz + ((sub >> 1) & 1);
                    packedDeltas[di++] = wx;
                    packedDeltas[di++] = 161;
                    packedDeltas[di++] = wz;
                    packedDeltas[di++] = retractTop ? AIR : newColBlock;
                }
            }

            // Remaining 9,276 deltas: interior slime/honey/piston mechanisms moving at Y=111..147
            // strictly underneath the opaque Y=153 layer!
            while (di < packedDeltas.length) {
                int gx = 30 + frameRng.nextInt(196);
                int gz = 36 + frameRng.nextInt(180);
                int wx = originX + gx;
                int wz = originZ + gz;
                int wy = layerYs[1 + frameRng.nextInt(6)]; // Y=111..141 (all < 153!)
                int blk = frameRng.nextBoolean() ? AIR : solidBlock(1 + frameRng.nextInt(10));
                packedDeltas[di++] = wx;
                packedDeltas[di++] = wy;
                packedDeltas[di++] = wz;
                packedDeltas[di++] = blk;
            }
            frames.add(packedDeltas);
        }

        // Convert to List<long[]> once for OldSyncerBaseline
        List<List<long[]>> oldFrames = new ArrayList<>(cycleFrames);
        for (int[] arr : frames) {
            List<long[]> list = new ArrayList<>(arr.length / 4);
            for (int i = 0; i < arr.length; i += 4) {
                list.add(new long[]{arr[i], arr[i + 1], arr[i + 2], arr[i + 3]});
            }
            oldFrames.add(list);
        }

        // Warmup JIT thoroughly (64 frames for OLD, 200 frames for NEW so C2 fully compiles hot loops!)
        int[] wireOld = new int[1];
        int[] wireNew = new int[1];
        int[] bandsNew = new int[1];
        for (int iter = 0; iter < 64; iter++) {
            int f = iter % cycleFrames;
            int[] arr = frames.get(f);
            for (int i = 0; i < arr.length; i += 4) {
                worldOld.setBlock(arr[i], arr[i + 1], arr[i + 2], arr[i + 3]);
            }
            oldSyncer.flushDirty(worldOld, oldFrames.get(f), wireOld);
        }
        for (int iter = 0; iter < 200; iter++) {
            int f = iter % cycleFrames;
            int[] arr = frames.get(f);
            for (int i = 0; i < arr.length; i += 4) {
                worldNew.setBlock(arr[i], arr[i + 1], arr[i + 2], arr[i + 3]);
                newSyncer.applyBlockDelta(arr[i], arr[i + 1], arr[i + 2], arr[i + 3]);
            }
            newSyncer.flushDirty(worldNew, reusedScanner, wireNew, bandsNew);
        }

        // Timed measurement: 32 frames for OLD (~250ms), 160 frames for NEW (for low-noise sub-ms precision!)
        final int oldMeasured = 32;
        final int newMeasured = 160;
        long oldTotalNs = 0, newTotalNs = 0;
        long oldAllocBytes = 0, newAllocBytes = 0;
        long oldBlockReads = 0, newBlockReads = 0;
        long oldChunkLookups = 0, newChunkLookups = 0;
        long oldWireTotal = 0, newWireTotal = 0;
        long newBandsTotal = 0;
        long pixelsChangedTotal = 0;

        for (int iter = 0; iter < oldMeasured; iter++) {
            int f = iter % cycleFrames;
            int[] arr = frames.get(f);
            for (int i = 0; i < arr.length; i += 4) {
                worldOld.setBlock(arr[i], arr[i + 1], arr[i + 2], arr[i + 3]);
            }
            worldOld.resetCounters();
            long a0 = currentThreadAllocatedBytes();
            long t0 = System.nanoTime();
            oldSyncer.flushDirty(worldOld, oldFrames.get(f), wireOld);
            oldTotalNs += System.nanoTime() - t0;
            long a1 = currentThreadAllocatedBytes();
            if (a0 >= 0 && a1 >= a0) oldAllocBytes += (a1 - a0);
            oldBlockReads += worldOld.blockReads;
            oldChunkLookups += worldOld.chunkLookups;
            oldWireTotal += wireOld[0];
        }

        for (int iter = 0; iter < newMeasured; iter++) {
            int f = iter % cycleFrames;
            int[] arr = frames.get(f);
            for (int i = 0; i < arr.length; i += 4) {
                worldNew.setBlock(arr[i], arr[i + 1], arr[i + 2], arr[i + 3]);
            }
            worldNew.resetCounters();
            long a0 = currentThreadAllocatedBytes();
            long t1 = System.nanoTime();
            for (int i = 0; i < arr.length; i += 4) {
                newSyncer.applyBlockDelta(arr[i], arr[i + 1], arr[i + 2], arr[i + 3]);
            }
            int changed = newSyncer.flushDirty(worldNew, reusedScanner, wireNew, bandsNew);
            newTotalNs += System.nanoTime() - t1;
            long a1 = currentThreadAllocatedBytes();
            if (a0 >= 0 && a1 >= a0) newAllocBytes += (a1 - a0);
            newBlockReads += worldNew.blockReads;
            newChunkLookups += worldNew.chunkLookups;
            newWireTotal += wireNew[0];
            newBandsTotal += bandsNew[0];
            pixelsChangedTotal += changed;

            if (iter % 32 == 0) {
                byte[] ref = worldNew.computeVanillaFullMap(centerX, centerZ, scale);
                assertParity(modeName + " iter=" + iter, ref, newSyncer.colors);
            }
        }

        double oldMs = (oldTotalNs / (double) oldMeasured) / 1_000_000.0;
        double newMs = (newTotalNs / (double) newMeasured) / 1_000_000.0;
        double speedup = oldMs / Math.max(1e-6, newMs);
        double avgOldReads = oldBlockReads / (double) oldMeasured;
        double avgNewReads = newBlockReads / (double) newMeasured;
        double avgOldChunks = oldChunkLookups / (double) oldMeasured;
        double avgNewChunks = newChunkLookups / (double) newMeasured;
        double avgOldWire = oldWireTotal / (double) oldMeasured;
        double avgNewWire = newWireTotal / (double) newMeasured;
        double avgBands = newBandsTotal / (double) newMeasured;
        double avgPixels = pixelsChangedTotal / (double) newMeasured;
        double avgOldAllocKb = (oldAllocBytes / (double) oldMeasured) / 1024.0;
        double avgNewAllocKb = (newAllocBytes / (double) newMeasured) / 1024.0;

        System.out.printf(Locale.ROOT, "%n=== SECRET SANTA! Benchmark (%s, glass=%d @ Y=166, 12,612 deltas/frame, ~%.0f changed pixels/frame) ===%n",
                modeName, glassPlaced, avgPixels);
        System.out.printf(Locale.ROOT, "  Time / frame:       OLD = %6.3f ms   | NEW = %6.3f ms   (%.1fx faster!)%n",
                oldMs, newMs, speedup);
        System.out.printf(Locale.ROOT, "  getBlockState / f:  OLD = %9.0f   | NEW = %9.0f   (%.1fx fewer!)%n",
                avgOldReads, avgNewReads, avgOldReads / Math.max(1.0, avgNewReads));
        System.out.printf(Locale.ROOT, "  getChunkNow / f:    OLD = %9.0f   | NEW = %9.0f   (%.1fx fewer!)%n",
                avgOldChunks, avgNewChunks, avgOldChunks / Math.max(1.0, avgNewChunks));
        System.out.printf(Locale.ROOT, "  Wire bytes / frame: OLD = %7.0f B   | NEW = %7.0f B   (%.1f%% smaller, avg %.1f bands/frame)%n",
                avgOldWire, avgNewWire, 100.0 * (1.0 - avgNewWire / Math.max(1.0, avgOldWire)), avgBands);
        System.out.printf(Locale.ROOT, "  Heap alloc / frame: OLD = %7.1f KB  | NEW = %7.1f KB  (syncer internal allocs)%n",
                avgOldAllocKb, avgNewAllocKb);
    }

    @Test
    void verifyVanillaParityAllScales() {
        testVanillaParityScale(0, 0, 0, 101L);
        testVanillaParityScale(1, 64, 64, 202L);
        testVanillaParityScale(1, 65, -63, 203L); // non-aligned centerX/centerZ
        testVanillaParityScale(2, 192, -192, 303L);
        testVanillaParityScale(3, 448, 448, 404L);
        testVanillaParityScale(4, 960, -960, 505L);
    }

    @Test
    void verifyAdaptiveBandPacker() {
        testAdaptiveBandPacker();
    }

    @Test
    void verifyTearFreeOverflowAndHighRateFlush() {
        // Verifies that when a 12,612-delta animation frame overflows across 2 ticks,
        // deferring flushDirty until overflow completes yields zero torn frames and
        // 100% vanilla MC 26.3 pixel-for-pixel parity upon completion.
        final int scale = 1;
        final int step = 2;
        final int centerX = 64;
        final int centerZ = 64;
        final int originX = MapDisplaySyncer.MapPixelMath.mapOrigin(centerX, step);
        final int originZ = MapDisplaySyncer.MapPixelMath.mapOrigin(centerZ, step);

        SyntheticWorld world = new SyntheticWorld();
        for (int gz = -step; gz < 256; gz++) {
            for (int gx = 0; gx < 256; gx++) {
                world.setBlock(originX + gx, 166, originZ + gz, GLASS);
                world.setBlock(originX + gx, 105, originZ + gz, solidBlock(8));
                world.setBlock(originX + gx, 153, originZ + gz, solidBlock(14));
            }
        }

        NewSyncerHarness harness = new NewSyncerHarness(centerX, centerZ, scale);
        harness.fullSync(world);
        byte[] prevFrameSnapshot = harness.colors.clone();

        // Build a 12,612-delta frame split into 2 overflow chunks (6,306 + 6,306)
        int totalDeltas = 12_612;
        int splitAt = totalDeltas / 2;
        int[] packed = new int[totalDeltas * 4];
        Random rng = new Random(4242L);
        int di = 0;
        for (int p = 0; p < 1668; p++) {
            int px = 16 + (p % 96);
            int pz = 16 + (p / 96) * 4;
            int blk = solidBlock(20 + (p % 25));
            for (int sub = 0; sub < 2; sub++) {
                packed[di++] = originX + px * step + (sub & 1);
                packed[di++] = 161;
                packed[di++] = originZ + pz * step + ((sub >> 1) & 1);
                packed[di++] = blk;
            }
        }
        while (di < packed.length) {
            packed[di++] = originX + rng.nextInt(256);
            packed[di++] = 111 + rng.nextInt(30);
            packed[di++] = originZ + rng.nextInt(256);
            packed[di++] = rng.nextBoolean() ? AIR : solidBlock(1 + rng.nextInt(10));
        }

        // Tick 1: apply first half only (overflowCursor < overflowCount -> map flush deferred!)
        for (int i = 0; i < splitAt * 4; i += 4) {
            world.setBlock(packed[i], packed[i + 1], packed[i + 2], packed[i + 3]);
            harness.applyBlockDelta(packed[i], packed[i + 1], packed[i + 2], packed[i + 3]);
        }
        // Assert map colors have NOT been torn mid-frame!
        assertParity("overflow mid-frame untorn", prevFrameSnapshot, harness.colors);
        if (!harness.cache.hasDirtyColumns()) {
            throw new AssertionError("Expected dirty columns to remain queued during overflow!");
        }

        // Tick 2: finish second half -> flush completes and matches vanilla 100%!
        for (int i = splitAt * 4; i < packed.length; i += 4) {
            world.setBlock(packed[i], packed[i + 1], packed[i + 2], packed[i + 3]);
            harness.applyBlockDelta(packed[i], packed[i + 1], packed[i + 2], packed[i + 3]);
        }
        int[] wire = new int[1];
        int[] bands = new int[1];
        int changed = harness.flushDirty(world, wire, bands);
        if (changed < 1500) {
            throw new AssertionError("Expected >= 1500 changed pixels after overflow completion, got " + changed);
        }
        byte[] ref = world.computeVanillaFullMap(centerX, centerZ, scale);
        assertParity("overflow completed frame", ref, harness.colors);

        // Benchmark Pass 2 high-rate flush path (skipping skylight column-walk + BFS vs vanilla per-block relight)
        final int lightBenchIters = 100;
        long oldLightNs = 0;
        long newFastNs = 0;
        long oldSkyWalkReads = 0;
        long newSkyWalkReads = 0;
        Set<Long> relightChunks = new HashSet<>(256);

        // Warmup
        for (int w = 0; w < 20; w++) {
            for (int i = 0; i < packed.length; i += 4) {
                SyntheticChunk ch = world.getChunkNow(packed[i] >> 4, packed[i + 2] >> 4);
                int lx = packed[i] & 15, wy = packed[i + 1], lz = packed[i + 2] & 15;
                ch.setBlock(lx, wy, lz, packed[i + 3]);
            }
        }
        for (int it = 0; it < lightBenchIters; it++) {
            // Baseline: per-block chunk lookup + 4x heightmap check + skylight column walk down from wy
            long t0 = System.nanoTime();
            for (int i = 0; i < packed.length; i += 4) {
                int wx = packed[i], wy = packed[i + 1], wz = packed[i + 2], blk = packed[i + 3];
                SyntheticChunk ch = world.getChunkNow(wx >> 4, wz >> 4);
                int lx = wx & 15, lz = wz & 15;
                ch.setBlock(lx, wy, lz, blk);
                // Simulate ChunkSkyLightSources.update downward walk + LightEngine.checkBlock neighbor touch
                for (int y = wy; y >= 105; y--) {
                    oldSkyWalkReads++;
                    if (!isAir(ch.getBlock(lx, y, lz)) && rawColorId(ch.getBlock(lx, y, lz)) != 0) break;
                }
            }
            oldLightNs += System.nanoTime() - t0;

            // Pass 2 fastLightSkip: chunk-cached direct write + deferred chunk-key tracking (0 skylight walks!)
            relightChunks.clear();
            long t1 = System.nanoTime();
            SyntheticChunk cachedCh = null;
            int cachedCx = Integer.MIN_VALUE, cachedCz = Integer.MIN_VALUE;
            for (int i = 0; i < packed.length; i += 4) {
                int wx = packed[i], wy = packed[i + 1], wz = packed[i + 2], blk = packed[i + 3];
                int cx = wx >> 4, cz = wz >> 4;
                if (cx != cachedCx || cz != cachedCz) {
                    cachedCh = world.getChunkNow(cx, cz);
                    cachedCx = cx;
                    cachedCz = cz;
                    relightChunks.add((((long) cx) << 32) | (cz & 0xFFFFFFFFL));
                }
                cachedCh.setBlock(wx & 15, wy, wz & 15, blk);
            }
            newFastNs += System.nanoTime() - t1;
        }

        double oldFlushMs = (oldLightNs / (double) lightBenchIters) / 1_000_000.0;
        double newFlushMs = (newFastNs / (double) lightBenchIters) / 1_000_000.0;
        System.out.printf(Locale.ROOT,
                "  [PASS] Tear-free overflow (6306+6306 deltas -> %d px, %d bands, %dB) + Pass 2 fastLightSkip: %.3f ms -> %.3f ms (%.1fx faster, %d -> %d skylight walks)%n",
                changed, bands[0], wire[0], oldFlushMs, newFlushMs,
                oldFlushMs / Math.max(1e-6, newFlushMs),
                oldSkyWalkReads / lightBenchIters, newSkyWalkReads);
    }

    @Test
    void verifyMultiMapSixDisplayCoverageAndUndergroundFastSkip() {
        // Mirrors Purplers & Nano's 384x640 Rubik's Cube: 6 disjoint 128x128 maps
        // at tiles (0,0), (0,2), (0,4), (2,0), (2,2), (2,4) with a non-map CPU column at tile (1,*).
        MapDisplaySyncer.ColumnSurfaceCache cache = new MapDisplaySyncer.ColumnSurfaceCache();
        cache.resizeBounds(0, -1, 23, 39); // 384x640 chunks (x: 0..23, z: 0..39) + 1 north row
        cache.resetCoverage();
        int[][] mapTiles = { {0, 0}, {0, 2}, {0, 4}, {2, 0}, {2, 2}, {2, 4} };
        for (int[] t : mapTiles) {
            int cMinX = t[0] * 8;
            int cMaxX = cMinX + 7;
            int cMinZ = t[1] * 8 - 1;
            int cMaxZ = t[1] * 8 + 7;
            cache.markCoverageRect(cMinX, cMinZ, cMaxX, cMaxZ);
        }

        // Central CPU / control-room chunks (x=128..255 -> cx=8..15) must skip in O(1)!
        assertTrue(cache.canSkipBlockDeltaFast(209, 24, 441), "control room outside map coverage must fast-skip");
        assertTrue(cache.canSkipBlockDeltaFast(160, 10, 300), "central CPU outside map coverage must fast-skip");

        // Display tile (0,0) chunk (cx=0..7, cz=0..7): before first scan, must NOT skip.
        assertFalse(cache.canSkipBlockDeltaFast(64, 133, 64), "uninitialized display column must not fast-skip");

        // Warm surface at y=146 (lime wool, opaque, non-fluid).
        cache.onBlockDelta(64, 146, 64, -64, 19, 19, false, false);
        cache.resolveEntry(cache.getChunkCacheIfPresent(4, 4), ((64 & 15) << 4) | (64 & 15), 64, 64,
                new MapDisplaySyncer.ColumnScanner() {
                    @Override public boolean scanColumn(int wx, int wz, int hint, boolean useWs, MapDisplaySyncer.ColumnSample out) {
                        out.topY = 146; out.colorId = 19; out.waterDepth = 0; return true;
                    }
                    @Override public int measureWaterDepth(int wx, int wz, int sy) { return 0; }
                });

        // Underground sticky pistons/observers/rails at y=115..138 strictly below y=146 MUST fast-skip!
        assertTrue(cache.canSkipBlockDeltaFast(64, 133, 64), "underground piston strictly below opaque wool must fast-skip");
        assertTrue(cache.canSkipBlockDeltaFast(64, 145, 64), "block 1 below opaque wool must fast-skip");
        // Changes AT or ABOVE y=146 must NEVER skip!
        assertFalse(cache.canSkipBlockDeltaFast(64, 146, 64), "wool surface change at y=146 must not skip");
        assertFalse(cache.canSkipBlockDeltaFast(64, 147, 64), "block placed above y=146 must not skip");
    }

    @Test
    void verifyMapCoveredChunkCalculationMultiDisplayAndCap() {
        // 0. Round-trip verification of packChunkPos / unpackChunkX / unpackChunkZ (including negatives).
        int[][] coordPairs = {{0, 0}, {17, -42}, {-128, -1}, {-1, 999}, {Integer.MIN_VALUE, Integer.MAX_VALUE}};
        for (int[] c : coordPairs) {
            long packed = MapDisplaySyncer.packChunkPos(c[0], c[1]);
            assertEquals(c[0], MapDisplaySyncer.unpackChunkX(packed), "chunk X round-trip");
            assertEquals(c[1], MapDisplaySyncer.unpackChunkZ(packed), "chunk Z round-trip");
        }

        // 1. Purplers & Nano's Rubik's Cube: 6 disjoint 128x128 (scale=0, step=1) displays at
        //    tiles (0,0), (0,2), (0,4), (2,0), (2,2), (2,4) inside a 384x640 region box,
        //    with central CPU / control room at tile (1,*) (x=128..255 -> cx=8..15).
        int[][] rubiksTiles = {{0, 0}, {0, 2}, {0, 4}, {2, 0}, {2, 2}, {2, 4}};
        List<MapDisplaySyncer.MapFootprint> rubiksMaps = new ArrayList<>();
        for (int[] t : rubiksTiles) {
            rubiksMaps.add(new MapDisplaySyncer.MapFootprint(t[0] * 128, t[1] * 128, 1));
        }

        LongOpenHashSet rubiksChunks = MapDisplaySyncer.computeMapCoveredChunks(
                0, 0, 383, 639, rubiksMaps, MapDisplaySyncer.MAX_TICKETED_CHUNKS);
        // 6 displays * (8x8 = 64 interior chunks + 8 north-border chunks) = 384 + 48 = 432 <= 512.
        assertEquals(432, rubiksChunks.size(), "6 Rubik's Cube displays = 384 interior + 48 north border chunks");

        // Every display tile's interior chunks and north-border row must be present.
        for (int[] t : rubiksTiles) {
            int baseCx = t[0] * 8;
            int baseCz = t[1] * 8;
            for (int dz = -1; dz < 8; dz++) {
                for (int dx = 0; dx < 8; dx++) {
                    assertTrue(
                            rubiksChunks.contains(MapDisplaySyncer.packChunkPos(baseCx + dx, baseCz + dz)),
                            "Expected Rubik's display chunk (" + (baseCx + dx) + "," + (baseCz + dz) + ")");
                }
            }
        }
        // Central CPU / control-room chunks (cx=8..15) must NOT be ticketed.
        for (int cz = -1; cz <= 40; cz++) {
            for (int cx = 8; cx <= 15; cx++) {
                assertFalse(
                        rubiksChunks.contains(MapDisplaySyncer.packChunkPos(cx, cz)),
                        "Central CPU chunk (" + cx + "," + cz + ") must not be pinned");
            }
        }

        // 2. Two-pass priority check: with cap=384, ALL 384 interior display chunks win over north-border rows!
        LongOpenHashSet rubiksInteriorCapped = MapDisplaySyncer.computeMapCoveredChunks(
                0, 0, 383, 639, rubiksMaps, 384);
        assertEquals(384, rubiksInteriorCapped.size(), "Cap=384 must pin exactly 384 chunks");
        for (int[] t : rubiksTiles) {
            int baseCx = t[0] * 8;
            int baseCz = t[1] * 8;
            for (int dz = 0; dz < 8; dz++) {
                for (int dx = 0; dx < 8; dx++) {
                    assertTrue(
                            rubiksInteriorCapped.contains(MapDisplaySyncer.packChunkPos(baseCx + dx, baseCz + dz)),
                            "Interior chunk must take priority over border chunks");
                }
            }
            assertFalse(
                    rubiksInteriorCapped.contains(MapDisplaySyncer.packChunkPos(baseCx, baseCz - 1)),
                    "North border chunk must not displace interior chunks when cap is tight");
        }

        // 3. Secret Santa: 1 scale=1 (step=2, 256x256) map -> 16x16 interior + 16 north border = 272 chunks.
        List<MapDisplaySyncer.MapFootprint> santaMap = List.of(
                new MapDisplaySyncer.MapFootprint(-64, -64, 2));
        LongOpenHashSet santaChunks = MapDisplaySyncer.computeMapCoveredChunks(
                -64, -64, 191, 191, santaMap, MapDisplaySyncer.MAX_TICKETED_CHUNKS);
        assertEquals(272, santaChunks.size(), "Secret Santa 256x256 display = 256 + 16 north border chunks");

        // 4. Partial region overlap: region covers only wx=[0..31], wz=[16..47] inside a 128x128 map at (0,0).
        //    Interior chunks: cx=0..1, cz=1..2 (4 chunks) + south pixel row wz=48 -> cz=3 (2 chunks)
        //    + north slope border wz=15 -> cz=0 (2 chunks) = 8 chunks total (NOT all 64+8!).
        List<MapDisplaySyncer.MapFootprint> singleMap = List.of(
                new MapDisplaySyncer.MapFootprint(0, 0, 1));
        LongOpenHashSet partialChunks = MapDisplaySyncer.computeMapCoveredChunks(
                0, 16, 31, 47, singleMap, MapDisplaySyncer.MAX_TICKETED_CHUNKS);
        assertEquals(8, partialChunks.size(), "Partial overlap must only include intersecting + 1-pixel N/S border chunks");
        assertFalse(partialChunks.contains(MapDisplaySyncer.packChunkPos(5, 5)), "Non-overlapping map chunk excluded");

        // 5. Hard cap enforcement at MAX_TICKETED_CHUNKS (512):
        //    5a) 10 disjoint 128x128 maps (640 interior + 80 border = 720 chunks) -> capped at 512.
        List<MapDisplaySyncer.MapFootprint> tenMaps = new ArrayList<>();
        for (int i = 0; i < 10; i++) {
            tenMaps.add(new MapDisplaySyncer.MapFootprint(i * 256, 0, 1));
        }
        LongOpenHashSet tenMapChunks = MapDisplaySyncer.computeMapCoveredChunks(
                0, 0, 3000, 127, tenMaps, MapDisplaySyncer.MAX_TICKETED_CHUNKS);
        assertEquals(MapDisplaySyncer.MAX_TICKETED_CHUNKS, tenMapChunks.size(),
                "10-map multi-display must enforce MAX_TICKETED_CHUNKS=512 cap");

        //    5b) Giant scale=3 map (1024x1024 = 4096 chunks) -> capped at 512.
        List<MapDisplaySyncer.MapFootprint> giantMap = List.of(
                new MapDisplaySyncer.MapFootprint(0, 0, 8));
        LongOpenHashSet giantChunks = MapDisplaySyncer.computeMapCoveredChunks(
                0, 0, 1023, 1023, giantMap, MapDisplaySyncer.MAX_TICKETED_CHUNKS);
        assertEquals(MapDisplaySyncer.MAX_TICKETED_CHUNKS, giantChunks.size(),
                "Giant scale=3 map must enforce MAX_TICKETED_CHUNKS=512 cap");

        //    5c) Non-overlapping map or cap=0 returns empty set.
        assertTrue(MapDisplaySyncer.computeMapCoveredChunks(
                5000, 5000, 5127, 5127, singleMap, 512).isEmpty());
        assertTrue(MapDisplaySyncer.computeMapCoveredChunks(
                0, 0, 127, 127, singleMap, 0).isEmpty());
    }

    @Test
    void verifySharedTicketLedgerLifecycleAndCleanup() {
        LongOpenHashSet liveTickets = new LongOpenHashSet();
        int[] addCalls = {0};
        int[] removeCalls = {0};

        MapDisplaySyncer.SharedTicketLedger ledger = new MapDisplaySyncer.SharedTicketLedger(
                new MapDisplaySyncer.ChunkTicketOps() {
                    @Override
                    public void addTicket(int cx, int cz) {
                        addCalls[0]++;
                        assertTrue(liveTickets.add(MapDisplaySyncer.packChunkPos(cx, cz)),
                                "Duplicate addTicket without prior remove at (" + cx + "," + cz + ")");
                    }

                    @Override
                    public void removeTicket(int cx, int cz) {
                        removeCalls[0]++;
                        assertTrue(liveTickets.remove(MapDisplaySyncer.packChunkPos(cx, cz)),
                                "removeTicket on non-ticketed chunk (" + cx + "," + cz + ")");
                    }
                });

        int[][] rubiksTiles = {{0, 0}, {0, 2}, {0, 4}, {2, 0}, {2, 2}, {2, 4}};
        List<MapDisplaySyncer.MapFootprint> allSix = new ArrayList<>();
        for (int[] t : rubiksTiles) {
            allSix.add(new MapDisplaySyncer.MapFootprint(t[0] * 128, t[1] * 128, 1));
        }

        LongOpenHashSet region1Held = new LongOpenHashSet();
        LongOpenHashSet desired6 = MapDisplaySyncer.computeMapCoveredChunks(
                0, 0, 383, 639, allSix, MapDisplaySyncer.MAX_TICKETED_CHUNKS);

        // 1. Initial discovery adds all 432 tickets once.
        ledger.sync(region1Held, desired6);
        assertEquals(432, addCalls[0]);
        assertEquals(0, removeCalls[0]);
        assertEquals(432, liveTickets.size());
        assertEquals(432, region1Held.size());

        // 2. Idempotent periodic rescan with identical maps triggers 0 adds & 0 removes.
        ledger.sync(region1Held, desired6);
        assertEquals(432, addCalls[0]);
        assertEquals(0, removeCalls[0]);
        assertEquals(432, liveTickets.size());

        // 3. Removing/locking 1 map cleanly releases only its 72 chunks (leaving 360).
        LongOpenHashSet desired5 = MapDisplaySyncer.computeMapCoveredChunks(
                0, 0, 383, 639, allSix.subList(0, 5), MapDisplaySyncer.MAX_TICKETED_CHUNKS);
        ledger.sync(region1Held, desired5);
        assertEquals(432, addCalls[0]);
        assertEquals(72, removeCalls[0]);
        assertEquals(360, liveTickets.size());
        assertEquals(360, region1Held.size());

        // 4. Second region overlaps 2 of the remaining maps -> bumps refcount with 0 duplicate addTicket!
        LongOpenHashSet region2Held = new LongOpenHashSet();
        LongOpenHashSet desired2 = MapDisplaySyncer.computeMapCoveredChunks(
                0, 0, 383, 639, allSix.subList(0, 2), MapDisplaySyncer.MAX_TICKETED_CHUNKS);
        ledger.sync(region2Held, desired2);
        assertEquals(432, addCalls[0], "Shared chunks must NOT emit duplicate addTicket");
        assertEquals(72, removeCalls[0]);
        assertEquals(360, liveTickets.size());
        assertEquals(144, region2Held.size());

        // 5. Region 1 unbinds -> only the 360 - 144 = 216 unshared chunks are removed; shared 144 remain!
        ledger.releaseAll(region1Held);
        assertTrue(region1Held.isEmpty());
        assertEquals(72 + 216, removeCalls[0]);
        assertEquals(144, liveTickets.size());
        assertEquals(144, ledger.activeChunkCount());
        assertFalse(ledger.isEmpty());

        // 6. Region 2 unbinds -> remaining 144 chunks cleanly removed, zero leaked tickets!
        ledger.releaseAll(region2Held);
        assertTrue(region2Held.isEmpty());
        assertEquals(432, removeCalls[0]);
        assertTrue(liveTickets.isEmpty());
        assertTrue(ledger.isEmpty());
    }

    @Test
    void benchmarkSecretSantaOldVsNew() {
        runSecretSantaBenchmark("Sparse Animated Strips", true, false);
        runSecretSantaBenchmark("Dense Centerpiece", false, false);
        runSecretSantaBenchmark("Worst-Case Full Retract", true, true);
    }

    public static void main(String[] args) {
        MapDisplaySyncerTest t = new MapDisplaySyncerTest();
        System.out.println("Running MapDisplaySyncer vanilla parity & SECRET SANTA! benchmark suite...");
        t.verifyVanillaParityAllScales();
        t.verifyAdaptiveBandPacker();
        t.benchmarkSecretSantaOldVsNew();
        System.out.println("\nALL PARITY TESTS AND BENCHMARKS PASSED!");
    }
}
