package io.schemat.nucleation.client;

import net.minecraft.client.multiplayer.ClientLevel;
import net.minecraft.core.BlockPos;
import net.minecraft.world.entity.Entity;
import net.minecraft.world.entity.player.Player;
import net.minecraft.world.level.block.entity.TickingBlockEntity;
import net.minecraft.world.level.block.piston.PistonMovingBlockEntity;

import java.util.ArrayList;
import java.util.HashMap;
import java.util.Iterator;
import java.util.List;
import java.util.Map;

/**
 * Manages all synced Nucleation regions on the client, advancing each region's
 * local {@link ClientRegionClock} independently every render frame and ticking
 * only the moving pistons &amp; entities belonging to that region.
 */
public final class ClientRegionManager {
    private static final Map<Integer, ClientRegionClock> BY_ID = new HashMap<>();
    private static volatile ClientRegionClock[] REGIONS = new ClientRegionClock[0];
    private static final List<TickingBlockEntity> TRACKED_TICKERS = new ArrayList<>();
    private static final ThreadLocal<ClientRegionClock> CURRENT_TICKING = new ThreadLocal<>();

    private ClientRegionManager() {}

    public static void clear() {
        BY_ID.clear();
        REGIONS = new ClientRegionClock[0];
        TRACKED_TICKERS.clear();
        CURRENT_TICKING.remove();
    }

    public static void applyRegionSync(List<NucleationClientMod.RegionEntry> entries) {
        if (entries == null || entries.isEmpty()) {
            BY_ID.clear();
            REGIONS = new ClientRegionClock[0];
            TRACKED_TICKERS.clear();
            return;
        }
        Map<Integer, ClientRegionClock> next = new HashMap<>(entries.size() * 2);
        for (NucleationClientMod.RegionEntry e : entries) {
            ClientRegionClock existing = BY_ID.get(e.id());
            if (existing != null) {
                existing.updateFromEntry(e);
                next.put(e.id(), existing);
            } else {
                next.put(e.id(), new ClientRegionClock(e));
            }
        }
        BY_ID.clear();
        BY_ID.putAll(next);
        REGIONS = next.values().toArray(ClientRegionClock[]::new);
    }

    public static void onRegionBeat(int regionId, int ticksAdvanced, boolean steppedWhilePaused) {
        ClientRegionClock clock = BY_ID.get(regionId);
        if (clock != null) {
            clock.onServerBeat(ticksAdvanced, steppedWhilePaused);
        }
    }

    public static boolean hasRegions() {
        return REGIONS.length > 0;
    }

    /** Returns the controlling region clock containing {@code pos}, or {@code null}. */
    public static ClientRegionClock findControlling(BlockPos pos) {
        ClientRegionClock[] arr = REGIONS;
        if (arr.length == 0 || pos == null) {
            return null;
        }
        for (int i = 0; i < arr.length; i++) {
            ClientRegionClock c = arr[i];
            if (c.controlsVisualTiming() && c.containsBlock(pos)) {
                return c;
            }
        }
        return null;
    }

    /** Returns the controlling region clock containing world point {@code (x,y,z)}, or {@code null}. */
    public static ClientRegionClock findControllingPoint(double x, double y, double z) {
        ClientRegionClock[] arr = REGIONS;
        if (arr.length == 0) {
            return null;
        }
        for (int i = 0; i < arr.length; i++) {
            ClientRegionClock c = arr[i];
            if (c.controlsVisualTiming() && c.containsPoint(x, y, z)) {
                return c;
            }
        }
        return null;
    }

    /** Returns the controlling region clock containing a non-player entity, or {@code null}. */
    public static ClientRegionClock findControlling(Entity entity) {
        if (entity == null || entity instanceof Player) {
            return null;
        }
        ClientRegionClock[] arr = REGIONS;
        if (arr.length == 0) {
            return null;
        }
        double x = entity.getX();
        double y = entity.getY();
        double z = entity.getZ();
        for (int i = 0; i < arr.length; i++) {
            ClientRegionClock c = arr[i];
            if (c.controlsVisualTiming() && c.containsPoint(x, y, z)) {
                return c;
            }
        }
        return null;
    }

    public static boolean isAnyRegionContaining(BlockPos pos) {
        ClientRegionClock[] arr = REGIONS;
        if (arr.length == 0 || pos == null) {
            return false;
        }
        for (int i = 0; i < arr.length; i++) {
            if (arr[i].containsBlock(pos)) {
                return true;
            }
        }
        return false;
    }

    public static boolean isTickingRegion(ClientRegionClock clock) {
        return clock != null && CURRENT_TICKING.get() == clock;
    }

    public static void onTickerAdded(TickingBlockEntity ticker) {
        if (ticker == null || ticker.isRemoved()) {
            return;
        }
        BlockPos pos = ticker.getPos();
        if (pos != null && isAnyRegionContaining(pos)) {
            TRACKED_TICKERS.add(ticker);
        }
    }

    /**
     * Called once per render frame after queued server packets are processed.
     * Advances each controlled region's local clock and ticks moving pistons
     * and non-player entities inside that region at the region's own TPS.
     */
    public static void onFrame(ClientLevel level, long nowMs) {
        if (level == null) {
            return;
        }
        ClientRegionClock[] arr = REGIONS;
        if (arr.length == 0) {
            return;
        }

        // Prune removed tickers periodically.
        if (!TRACKED_TICKERS.isEmpty()) {
            Iterator<TickingBlockEntity> it = TRACKED_TICKERS.iterator();
            while (it.hasNext()) {
                if (it.next().isRemoved()) {
                    it.remove();
                }
            }
        }

        for (int i = 0; i < arr.length; i++) {
            ClientRegionClock clock = arr[i];
            clock.update(nowMs);
            if (!clock.controlsVisualTiming()) {
                continue;
            }
            int ticks = clock.consumeTicksDue();
            if (ticks <= 0) {
                continue;
            }
            CURRENT_TICKING.set(clock);
            try {
                for (int t = 0; t < ticks; t++) {
                    tickRegionOnce(level, clock);
                }
            } finally {
                CURRENT_TICKING.remove();
            }
        }
    }

    private static void tickRegionOnce(ClientLevel level, ClientRegionClock clock) {
        // 1. Tick moving pistons inside this region.
        if (!TRACKED_TICKERS.isEmpty()) {
            // Snapshot count so any ticker spawned mid-tick waits cleanly for next tick.
            int count = TRACKED_TICKERS.size();
            for (int i = 0; i < count; i++) {
                TickingBlockEntity ticker = TRACKED_TICKERS.get(i);
                if (ticker.isRemoved()) {
                    continue;
                }
                BlockPos pos = ticker.getPos();
                if (pos != null && clock.containsBlock(pos)
                        && level.getBlockEntity(pos) instanceof PistonMovingBlockEntity) {
                    ticker.tick();
                }
            }
        }

        // 2. Tick non-player entities inside this region (minecarts, items, fireballs).
        List<Entity> toTick = null;
        for (Entity entity : level.entitiesForRendering()) {
            if (entity instanceof Player || entity.isRemoved() || entity.isPassenger()) {
                continue;
            }
            if (clock.containsPoint(entity.getX(), entity.getY(), entity.getZ())) {
                if (toTick == null) {
                    toTick = new ArrayList<>(8);
                }
                toTick.add(entity);
            }
        }
        if (toTick != null) {
            for (int i = 0, n = toTick.size(); i < n; i++) {
                Entity entity = toTick.get(i);
                if (!entity.isRemoved()) {
                    level.tickNonPassenger(entity);
                }
            }
        }
    }
}
