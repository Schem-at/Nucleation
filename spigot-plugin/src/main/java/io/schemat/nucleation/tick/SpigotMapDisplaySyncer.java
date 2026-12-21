package io.schemat.nucleation.tick;

import java.util.ArrayList;
import java.util.HashSet;
import java.util.List;
import java.util.Set;
import org.bukkit.Bukkit;
import org.bukkit.World;
import org.bukkit.entity.ItemFrame;
import org.bukkit.entity.Player;
import org.bukkit.inventory.ItemStack;
import org.bukkit.inventory.meta.MapMeta;
import org.bukkit.map.MapView;

/**
 * Pure-Bukkit map display propagator for Spigot/Paper regions.
 *
 * <p>Discovers loaded unlocked {@link MapView}s whose XZ area overlaps the
 * bound region (from item frames and player inventories) and triggers
 * {@link Player#sendMap(MapView)} whenever surface blocks inside the map's
 * footprint change so item-frame displays stay responsive during warps.
 */
final class SpigotMapDisplaySyncer {
    private static final int MAP_SIZE = 128;
    private static final int RESCAN_INTERVAL_TICKS = 100;

    private record TrackedMap(MapView view, int step, int originX, int originZ) {
        int maxX() { return originX + MAP_SIZE * step - 1; }
        int maxZ() { return originZ + MAP_SIZE * step - 1; }
    }

    private final IntBox box;
    private final List<TrackedMap> overlappingMaps = new ArrayList<>();
    private final Set<Long> dirtyColumns = new HashSet<>();
    private long lastScanTick = -RESCAN_INTERVAL_TICKS;
    private volatile int lastPixelsUpdated = 0;

    SpigotMapDisplaySyncer(IntBox box) {
        this.box = box;
    }

    public boolean hasOverlappingMaps() {
        return !overlappingMaps.isEmpty();
    }

    public int getOverlappingMapCount() {
        return overlappingMaps.size();
    }

    public int getLastPixelsUpdated() {
        return lastPixelsUpdated;
    }

    public void maybeRefreshMaps(World world, long serverTick) {
        if (serverTick - lastScanTick < RESCAN_INTERVAL_TICKS) {
            return;
        }
        lastScanTick = serverTick;
        discoverOverlappingMaps(world);
    }

    @SuppressWarnings("deprecation")
    public void discoverOverlappingMaps(World world) {
        Set<Integer> ids = new HashSet<>();
        for (TrackedMap tm : overlappingMaps) {
            ids.add(tm.view.getId());
        }
        for (ItemFrame frame : world.getEntitiesByClass(ItemFrame.class)) {
            collectMapId(frame.getItem(), ids);
        }
        for (Player p : world.getPlayers()) {
            for (ItemStack st : p.getInventory().getContents()) {
                collectMapId(st, ids);
            }
        }
        overlappingMaps.clear();
        for (int id : ids) {
            MapView view = Bukkit.getMap(id);
            if (view == null || view.isLocked() || view.getWorld() == null
                    || !view.getWorld().getUID().equals(world.getUID())) {
                continue;
            }
            int step = 1 << view.getScale().getValue();
            int ox = view.getCenterX() - 64 * step;
            int oz = view.getCenterZ() - 64 * step;
            int maxX = ox + MAP_SIZE * step - 1;
            int maxZ = oz + MAP_SIZE * step - 1;
            if (maxX >= box.minX() && ox <= box.maxX() && maxZ >= box.minZ() && oz <= box.maxZ()) {
                overlappingMaps.add(new TrackedMap(view, step, ox, oz));
            }
        }
    }

    private static void collectMapId(ItemStack stack, Set<Integer> out) {
        if (stack == null || stack.getType().isAir() || !stack.hasItemMeta()) return;
        if (stack.getItemMeta() instanceof MapMeta mm && mm.hasMapView()) {
            MapView v = mm.getMapView();
            if (v != null) out.add(v.getId());
        }
    }

    public void markColumnDirty(int wx, int wz) {
        if (overlappingMaps.isEmpty()) return;
        dirtyColumns.add((((long) wx) << 32) | (wz & 0xFFFFFFFFL));
    }

    public int flushDirtyPixels(World world) {
        if (dirtyColumns.isEmpty() || overlappingMaps.isEmpty()) {
            dirtyColumns.clear();
            return 0;
        }
        int touched = 0;
        List<Player> players = world.getPlayers();
        for (TrackedMap tm : overlappingMaps) {
            if (tm.view.isLocked()) continue;
            boolean hit = false;
            for (long packed : dirtyColumns) {
                int wx = (int) (packed >> 32);
                int wz = (int) packed;
                if (wx >= tm.originX && wx <= tm.maxX() && wz >= tm.originZ - tm.step && wz <= tm.maxZ()) {
                    hit = true;
                    touched++;
                }
            }
            if (hit && !players.isEmpty()) {
                for (Player p : players) {
                    p.sendMap(tm.view);
                }
            }
        }
        dirtyColumns.clear();
        lastPixelsUpdated = touched;
        return touched;
    }
}
