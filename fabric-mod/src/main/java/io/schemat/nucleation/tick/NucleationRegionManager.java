package io.schemat.nucleation.tick;

import java.util.ArrayList;
import java.util.Collection;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import net.minecraft.core.BlockPos;
import net.minecraft.resources.ResourceKey;
import net.minecraft.server.MinecraftServer;
import net.minecraft.server.level.ServerLevel;
import net.minecraft.world.level.Level;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.levelgen.structure.BoundingBox;

/**
 * Manages all active Nucleation-accelerated regions across server dimensions.
 */
public final class NucleationRegionManager {
    private static final Map<String, RegionEngine> REGIONS = new LinkedHashMap<>();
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

    public static boolean onPlayerUseBlock(ServerLevel level, BlockPos pos) {
        if (REGIONS.isEmpty()) {
            return false;
        }
        ResourceKey<Level> dim = level.dimension();
        for (RegionEngine region : REGIONS.values()) {
            if (region.getDimension().equals(dim) && region.contains(pos)) {
                return region.onPlayerUseBlock(level, pos);
            }
        }
        return false;
    }

    public static void onExternalSetBlock(Level level, BlockPos pos, BlockState state) {
        if (REGIONS.isEmpty() || level.isClientSide()) {
            return;
        }
        ResourceKey<Level> dim = level.dimension();
        for (RegionEngine region : REGIONS.values()) {
            if (region.getDimension().equals(dim) && region.contains(pos)) {
                region.onExternalSetBlock(pos, state);
            }
        }
    }

    public static RegionEngine bind(String name, ServerLevel level, BoundingBox box) {
        RegionEngine existing = REGIONS.remove(name);
        if (existing != null) {
            existing.unbind(level.getServer().getLevel(existing.getDimension()));
        }
        // Reject overlapping regions in the same dimension so tick ownership is unambiguous.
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
        for (RegionEngine region : REGIONS.values()) {
            if (region.isPaused() || region.getRate() <= 0) {
                continue;
            }
            ServerLevel level = server.getLevel(region.getDimension());
            if (level == null) {
                continue;
            }
            try {
                region.stepAndFlush(level, region.getRate(), false);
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
