package io.schemat.nucleation.tick;

import java.util.ArrayList;
import java.util.Collection;
import java.util.Iterator;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.UUID;
import net.minecraft.core.BlockPos;
import net.minecraft.resources.ResourceKey;
import net.minecraft.server.MinecraftServer;
import net.minecraft.server.level.ServerLevel;
import net.minecraft.server.level.ServerPlayer;
import net.minecraft.world.level.Level;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.levelgen.structure.BoundingBox;

/**
 * Manages all active Nucleation-accelerated regions across server dimensions,
 * including 1-block boundary-halo mirroring and live player container tracking.
 */
public final class NucleationRegionManager {
    private record WatchedContainer(ResourceKey<Level> dimension, BlockPos pos) {}

    private static final Map<String, RegionEngine> REGIONS = new LinkedHashMap<>();
    private static final Map<UUID, WatchedContainer> WATCHED_CONTAINERS = new LinkedHashMap<>();
    private static final ThreadLocal<Boolean> FLUSHING = ThreadLocal.withInitial(() -> Boolean.FALSE);

    private NucleationRegionManager() {}

    public static void beginFlush() {
        FLUSHING.set(Boolean.TRUE);
    }

    public static void endFlush() {
        FLUSHING.set(Boolean.FALSE);
    }

    public static boolean isFlushing() {
        return Boolean.TRUE.equals(FLUSHING.get());
    }

    public static boolean isTickSuppressed(Level level, BlockPos pos) {
        if (REGIONS.isEmpty() || level.isClientSide()) {
            return false;
        }
        ResourceKey<Level> dim = level.dimension();
        for (RegionEngine region : REGIONS.values()) {
            if (region.getDimension().equals(dim) && region.contains(pos)) {
                return true;
            }
        }
        return false;
    }

    public static boolean onPlayerUseBlock(ServerLevel level, BlockPos pos, BlockState clickedState) {
        if (REGIONS.isEmpty()) {
            return false;
        }
        ResourceKey<Level> dim = level.dimension();
        for (RegionEngine region : REGIONS.values()) {
            if (region.getDimension().equals(dim) && region.contains(pos)) {
                return region.onPlayerUseBlock(level, pos, clickedState);
            }
        }
        return false;
    }

    /**
     * Track a container that a player opened inside a bound region so live
     * inventory/crafter edits sync back to native while open and when closed.
     */
    public static void trackPlayerContainer(ServerPlayer player, ServerLevel level, BlockPos pos) {
        if (REGIONS.isEmpty()) {
            return;
        }
        WATCHED_CONTAINERS.put(player.getUUID(), new WatchedContainer(level.dimension(), pos.immutable()));
    }

    /**
     * Forward external block edits inside the region OR on its 1-block outer
     * boundary halo so signals from vanilla blocks outside cross cleanly in.
     */
    public static void onExternalSetBlock(Level level, BlockPos pos, BlockState state) {
        if (REGIONS.isEmpty() || level.isClientSide()) {
            return;
        }
        ResourceKey<Level> dim = level.dimension();
        for (RegionEngine region : REGIONS.values()) {
            if (region.getDimension().equals(dim) && region.containsWithHalo(pos)) {
                region.onExternalSetBlock(pos, state);
            }
        }
    }

    public static RegionEngine bind(String name, ServerLevel level, BoundingBox box) {
        RegionEngine existing = REGIONS.remove(name);
        if (existing != null) {
            existing.unbind(level.getServer().getLevel(existing.getDimension()));
        }
        ResourceKey<Level> dim = level.dimension();
        for (RegionEngine other : REGIONS.values()) {
            if (other.getDimension().equals(dim) && other.getBox().intersects(box)) {
                throw new IllegalArgumentException(
                        "Region '" + name + "' overlaps existing region '" + other.getName() + "'.");
            }
        }
        RegionEngine engine = RegionEngine.bind(name, level, box);
        REGIONS.put(name, engine);
        return engine;
    }

    public static RegionEngine unbind(String name, MinecraftServer server) {
        RegionEngine removed = REGIONS.remove(name);
        if (removed != null) {
            removed.unbind(server.getLevel(removed.getDimension()));
        }
        return removed;
    }

    public static int unbindAll(MinecraftServer server) {
        List<RegionEngine> copy = new ArrayList<>(REGIONS.values());
        REGIONS.clear();
        WATCHED_CONTAINERS.clear();
        for (RegionEngine r : copy) {
            r.unbind(server != null ? server.getLevel(r.getDimension()) : null);
        }
        return copy.size();
    }

    public static RegionEngine get(String name) {
        return REGIONS.get(name);
    }

    public static RegionEngine getSingleOrNamed(String name) {
        if (name != null && !name.isEmpty()) {
            return REGIONS.get(name);
        }
        if (REGIONS.size() == 1) {
            return REGIONS.values().iterator().next();
        }
        return REGIONS.get("default");
    }

    public static Collection<RegionEngine> all() {
        return REGIONS.values();
    }

    public static void onServerTick(MinecraftServer server) {
        if (REGIONS.isEmpty()) {
            return;
        }

        // Sync any container currently open (or just closed) by a player inside a bound region.
        if (!WATCHED_CONTAINERS.isEmpty()) {
            Iterator<Map.Entry<UUID, WatchedContainer>> it = WATCHED_CONTAINERS.entrySet().iterator();
            while (it.hasNext()) {
                Map.Entry<UUID, WatchedContainer> entry = it.next();
                ServerPlayer player = server.getPlayerList().getPlayer(entry.getKey());
                WatchedContainer wc = entry.getValue();
                ServerLevel level = server.getLevel(wc.dimension());
                if (level != null) {
                    for (RegionEngine region : REGIONS.values()) {
                        if (region.getDimension().equals(wc.dimension()) && region.contains(wc.pos())) {
                            region.syncContainerFromLevel(level, wc.pos());
                        }
                    }
                }
                if (player == null || player.containerMenu == player.inventoryMenu) {
                    it.remove();
                }
            }
        }

        for (RegionEngine region : REGIONS.values()) {
            ServerLevel level = server.getLevel(region.getDimension());
            if (level == null) {
                continue;
            }
            try {
                region.onServerTick(level);
            } catch (RuntimeException e) {
                NucleationTickMod.LOGGER.error(
                        "[nucleation-tick] Error stepping region '{}'; pausing region.",
                        region.getName(), e);
                region.setPaused(true);
            }
        }
    }

    public static void onServerStopping(MinecraftServer server) {
        unbindAll(server);
    }
}
