package io.schemat.nucleation.tick;

import it.unimi.dsi.fastutil.longs.LongIterator;
import it.unimi.dsi.fastutil.longs.LongOpenHashSet;
import java.io.IOException;
import java.nio.file.DirectoryStream;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.HashSet;
import java.util.List;
import java.util.Map;
import java.util.Optional;
import java.util.Set;
import net.minecraft.core.BlockPos;
import net.minecraft.core.component.DataComponents;
import net.minecraft.network.protocol.game.ClientboundMapItemDataPacket;
import net.minecraft.resources.ResourceKey;
import net.minecraft.server.level.ServerLevel;
import net.minecraft.server.level.ServerPlayer;
import net.minecraft.world.entity.decoration.ItemFrame;
import net.minecraft.world.item.ItemStack;
import net.minecraft.world.level.Level;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.chunk.LevelChunk;
import net.minecraft.world.level.entity.EntityTypeTest;
import net.minecraft.world.level.levelgen.Heightmap;
import net.minecraft.world.level.levelgen.structure.BoundingBox;
import net.minecraft.world.level.material.MapColor;
import net.minecraft.world.level.saveddata.maps.MapId;
import net.minecraft.world.level.saveddata.maps.MapItemSavedData;
import net.minecraft.world.level.storage.LevelResource;

/**
 * Direct O(changed pixels) map-display propagator for Nucleation regions.
 *
 * <p>Vanilla Minecraft only updates {@link MapItemSavedData} when a player or
 * Carpet bot holds the map in hand, scanning all 16,384 pixels at 20 Hz.
 * This syncer instead tracks only the exact {@code (wx, wz)} columns whose
 * block type or fluid state changed during a Nucleation flush, recomputes only
 * those pixels (plus their immediate south neighbor for exact vanilla slope
 * shading) directly from {@link Heightmap.Types#WORLD_SURFACE}, updates
 * {@link MapItemSavedData}, and broadcasts a single minimal
 * {@link ClientboundMapItemDataPacket} patch to players in the dimension so
 * item-frame wall displays (like Sudoku boards) update live during warps and
 * high-rate simulations with zero Carpet bot required.
 */
final class MapDisplaySyncer {
    private static final int MAP_SIZE = 128;
    private static final int RESCAN_INTERVAL_TICKS = 100;

    private record TrackedMap(
            MapId mapId,
            MapItemSavedData data,
            int step,
            int originX,
            int originZ
    ) {
        int maxX() {
            return originX + MAP_SIZE * step - 1;
        }

        int maxZ() {
            return originZ + MAP_SIZE * step - 1;
        }
    }

    private final BoundingBox box;
    private final List<TrackedMap> overlappingMaps = new ArrayList<>();
    private final LongOpenHashSet dirtyColumns = new LongOpenHashSet(256);

    // Zero-allocation per-flush pixel deduplication stamp table (128x128 = 16,384).
    private final int[] pixelStamp = new int[MAP_SIZE * MAP_SIZE];
    private final int[] dirtyPixelBuf = new int[MAP_SIZE * MAP_SIZE];
    private int currentStamp = 0;

    // Scratch mutable positions & chunk cache reused across every flush.
    private final BlockPos.MutableBlockPos scratchPos = new BlockPos.MutableBlockPos();
    private final BlockPos.MutableBlockPos scratchFluidPos = new BlockPos.MutableBlockPos();
    private final Map<MapColor, Integer> scratchColorCounts = new HashMap<>(16);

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

    public int getOverlappingMapCount() {
        return overlappingMaps.size();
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

    /** Periodically discover loaded maps whose XZ bounds intersect this region. */
    public void maybeRefreshMaps(ServerLevel level, long serverTick) {
        if (serverTick - lastScanTick < RESCAN_INTERVAL_TICKS && initialDiskScanDone) {
            return;
        }
        lastScanTick = serverTick;
        discoverOverlappingMaps(level, !initialDiskScanDone);
        initialDiskScanDone = true;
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

        ResourceKey<Level> dim = level.dimension();
        overlappingMaps.clear();
        for (int rawId : candidateIds) {
            MapId id = new MapId(rawId);
            MapItemSavedData data = level.getMapData(id);
            if (data == null || data.locked || !dim.equals(data.dimension)) {
                continue;
            }
            int step = 1 << data.scale;
            int originX = data.centerX - 64 * step;
            int originZ = data.centerZ - 64 * step;
            int maxX = originX + MAP_SIZE * step - 1;
            int maxZ = originZ + MAP_SIZE * step - 1;
            if (maxX >= box.minX() && originX <= box.maxX()
                    && maxZ >= box.minZ() && originZ <= box.maxZ()) {
                overlappingMaps.add(new TrackedMap(id, data, step, originX, originZ));
            }
        }
    }

    /** Record a world XZ column whose top surface or block/fluid type changed. */
    public void markColumnDirty(int wx, int wz) {
        if (overlappingMaps.isEmpty()) {
            return;
        }
        dirtyColumns.add((((long) wx) << 32) | (wz & 0xFFFFFFFFL));
    }

    /** Recompute only dirty pixels across overlapping maps and broadcast minimal patch packets. */
    public int flushDirtyPixels(ServerLevel level) {
        if (dirtyColumns.isEmpty() || overlappingMaps.isEmpty()) {
            dirtyColumns.clear();
            return 0;
        }
        long t0 = System.nanoTime();
        int totalChanged = 0;

        for (int m = 0, mn = overlappingMaps.size(); m < mn; m++) {
            TrackedMap tm = overlappingMaps.get(m);
            if (tm.data.locked) {
                continue;
            }
            int dirtyCount = collectDirtyPixelsForMap(tm);
            if (dirtyCount == 0) {
                continue;
            }
            totalChanged += updateAndBroadcastPixels(level, tm, dirtyCount);
        }

        dirtyColumns.clear();
        lastPixelsUpdated = totalChanged;
        lastSyncNs = System.nanoTime() - t0;
        return totalChanged;
    }

    /** Force-recompute every map pixel overlapping this region and push the minimal changed patch. */
    public int forceSyncRegionMaps(ServerLevel level) {
        discoverOverlappingMaps(level, true);
        if (overlappingMaps.isEmpty()) {
            return 0;
        }
        long t0 = System.nanoTime();
        int totalChanged = 0;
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
                for (int px = minPx; px <= maxPx; px++) {
                    dirtyPixelBuf[count++] = (pz << 7) | px;
                }
            }
            if (count > 0) {
                totalChanged += updateAndBroadcastPixels(level, tm, count);
            }
        }
        lastPixelsUpdated = totalChanged;
        lastSyncNs = System.nanoTime() - t0;
        return totalChanged;
    }

    private int collectDirtyPixelsForMap(TrackedMap tm) {
        int stamp = nextStamp();
        int count = 0;
        int step = tm.step;
        int ox = tm.originX;
        int oz = tm.originZ;
        int maxX = tm.maxX();
        int maxZ = tm.maxZ();

        LongIterator it = dirtyColumns.iterator();
        while (it.hasNext()) {
            long packed = it.nextLong();
            int wx = (int) (packed >> 32);
            int wz = (int) packed;
            if (wx < ox || wx > maxX || wz < oz - step || wz > maxZ) {
                continue;
            }
            int px = Math.floorDiv(wx - ox, step);
            int pz = Math.floorDiv(wz - oz, step);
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
            // Vanilla north-south slope shading depends on the pixel immediately north,
            // so updating (px, pz) can also change the brightness of (px, pz + 1).
            int southPz = pz + 1;
            if (southPz >= 0 && southPz < MAP_SIZE) {
                int idx = (southPz << 7) | px;
                if (pixelStamp[idx] != stamp) {
                    pixelStamp[idx] = stamp;
                    dirtyPixelBuf[count++] = idx;
                }
            }
        }
        return count;
    }

    private int nextStamp() {
        currentStamp++;
        if (currentStamp == Integer.MAX_VALUE) {
            java.util.Arrays.fill(pixelStamp, 0);
            currentStamp = 1;
        }
        return currentStamp;
    }

    private int updateAndBroadcastPixels(ServerLevel level, TrackedMap tm, int dirtyCount) {
        int minPx = MAP_SIZE;
        int minPz = MAP_SIZE;
        int maxPx = -1;
        int maxPz = -1;
        int changed = 0;

        for (int i = 0; i < dirtyCount; i++) {
            int idx = dirtyPixelBuf[i];
            int px = idx & 127;
            int pz = idx >>> 7;
            byte newPacked = tm.step == 1
                    ? computePixelScale0(level, tm.originX + px, tm.originZ + pz, px, pz)
                    : computePixelScaled(level, tm.originX + px * tm.step, tm.originZ + pz * tm.step, tm.step, px, pz);
            if (tm.data.updateColor(px, pz, newPacked)) {
                changed++;
                if (px < minPx) minPx = px;
                if (px > maxPx) maxPx = px;
                if (pz < minPz) minPz = pz;
                if (pz > maxPz) maxPz = pz;
            }
        }

        if (changed == 0) {
            return 0;
        }

        List<ServerPlayer> players = level.players();
        if (players.isEmpty()) {
            return changed;
        }

        int w = maxPx - minPx + 1;
        int h = maxPz - minPz + 1;
        byte[] patchBytes = new byte[w * h];
        byte[] colors = tm.data.colors;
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
        for (int i = 0, n = players.size(); i < n; i++) {
            players.get(i).connection.send(packet);
        }
        return changed;
    }

    /** Fast O(1) vanilla-exact pixel evaluator for scale=0 maps (1 block = 1 pixel). */
    private byte computePixelScale0(ServerLevel level, int wx, int wz, int px, int pz) {
        int minY = level.getMinY();
        LevelChunk chunk = level.getChunkSource().getChunkNow(wx >> 4, wz >> 4);
        if (chunk == null) {
            return 0;
        }
        int y = chunk.getHeight(Heightmap.Types.WORLD_SURFACE, wx & 15, wz & 15) + 1;
        BlockState state;
        MapColor color = MapColor.NONE;
        int waterDepth = 0;

        if (y > minY) {
            do {
                y--;
                scratchPos.set(wx, y, wz);
                state = chunk.getBlockState(scratchPos);
                color = state.getMapColor(level, scratchPos);
            } while (color == MapColor.NONE && y > minY);

            if (y > minY && !state.getFluidState().isEmpty()) {
                int fy = y - 1;
                scratchFluidPos.set(wx, fy, wz);
                BlockState below;
                do {
                    scratchFluidPos.setY(fy--);
                    below = chunk.getBlockState(scratchFluidPos);
                    waterDepth++;
                } while (fy > minY && !below.getFluidState().isEmpty());
            }
        }

        if (color == MapColor.NONE) {
            return 0;
        }

        MapColor.Brightness brightness;
        if (color == MapColor.WATER) {
            double d = waterDepth * 0.1 + ((px + pz & 1) * 0.2);
            if (d < 0.5) {
                brightness = MapColor.Brightness.HIGH;
            } else if (d > 0.9) {
                brightness = MapColor.Brightness.LOW;
            } else {
                brightness = MapColor.Brightness.NORMAL;
            }
        } else {
            double prevY = sampleSurfaceHeight(level, wx, wz - 1);
            double d = (y - prevY) * 0.8 + (((px + pz & 1) - 0.5) * 0.4);
            if (d > 0.6) {
                brightness = MapColor.Brightness.HIGH;
            } else if (d < -0.6) {
                brightness = MapColor.Brightness.LOW;
            } else {
                brightness = MapColor.Brightness.NORMAL;
            }
        }
        return color.getPackedId(brightness);
    }

    /** General vanilla-exact pixel evaluator for scale 1..4 maps (step×step blocks per pixel). */
    private byte computePixelScaled(ServerLevel level, int baseX, int baseZ, int step, int px, int pz) {
        int minY = level.getMinY();
        scratchColorCounts.clear();
        double ySum = 0.0;
        int waterDepth = 0;

        for (int dx = 0; dx < step; dx++) {
            int wx = baseX + dx;
            int cx = wx >> 4;
            for (int dz = 0; dz < step; dz++) {
                int wz = baseZ + dz;
                LevelChunk chunk = level.getChunkSource().getChunkNow(cx, wz >> 4);
                if (chunk == null) {
                    continue;
                }
                int y = chunk.getHeight(Heightmap.Types.WORLD_SURFACE, wx & 15, wz & 15) + 1;
                BlockState state = null;
                MapColor color = MapColor.NONE;
                if (y > minY) {
                    do {
                        y--;
                        scratchPos.set(wx, y, wz);
                        state = chunk.getBlockState(scratchPos);
                        color = state.getMapColor(level, scratchPos);
                    } while (color == MapColor.NONE && y > minY);

                    if (y > minY && state != null && !state.getFluidState().isEmpty()) {
                        int fy = y - 1;
                        scratchFluidPos.set(wx, fy, wz);
                        BlockState below;
                        do {
                            scratchFluidPos.setY(fy--);
                            below = chunk.getBlockState(scratchFluidPos);
                            waterDepth++;
                        } while (fy > minY && !below.getFluidState().isEmpty());
                    }
                }
                ySum += y;
                scratchColorCounts.merge(color, 1, Integer::sum);
            }
        }

        MapColor dominant = MapColor.NONE;
        int bestCount = -1;
        for (Map.Entry<MapColor, Integer> e : scratchColorCounts.entrySet()) {
            if (e.getValue() > bestCount) {
                bestCount = e.getValue();
                dominant = e.getKey();
            }
        }
        if (dominant == MapColor.NONE) {
            return 0;
        }

        double avgY = ySum / (double) (step * step);
        MapColor.Brightness brightness;
        if (dominant == MapColor.WATER) {
            double avgDepth = waterDepth / (double) (step * step);
            double d = avgDepth * 0.1 + ((px + pz & 1) * 0.2);
            brightness = d < 0.5 ? MapColor.Brightness.HIGH
                    : (d > 0.9 ? MapColor.Brightness.LOW : MapColor.Brightness.NORMAL);
        } else {
            double prevSum = 0.0;
            for (int dx = 0; dx < step; dx++) {
                for (int dz = 0; dz < step; dz++) {
                    prevSum += sampleSurfaceHeight(level, baseX + dx, baseZ - step + dz);
                }
            }
            double prevY = prevSum / (double) (step * step);
            double d = (avgY - prevY) * 4.0 / (step + 4) + (((px + pz & 1) - 0.5) * 0.4);
            brightness = d > 0.6 ? MapColor.Brightness.HIGH
                    : (d < -0.6 ? MapColor.Brightness.LOW : MapColor.Brightness.NORMAL);
        }
        return dominant.getPackedId(brightness);
    }

    private double sampleSurfaceHeight(ServerLevel level, int wx, int wz) {
        LevelChunk chunk = level.getChunkSource().getChunkNow(wx >> 4, wz >> 4);
        if (chunk == null) {
            return 0.0;
        }
        int minY = level.getMinY();
        int y = chunk.getHeight(Heightmap.Types.WORLD_SURFACE, wx & 15, wz & 15) + 1;
        if (y <= minY) {
            return y;
        }
        MapColor color;
        do {
            y--;
            scratchPos.set(wx, y, wz);
            color = chunk.getBlockState(scratchPos).getMapColor(level, scratchPos);
        } while (color == MapColor.NONE && y > minY);
        return y;
    }
}
