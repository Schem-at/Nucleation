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
 * Zero-allocation pure-Bukkit map display propagator for Spigot/Paper regions.
 *
 * <p>Discovers loaded unlocked {@link MapView}s whose XZ area overlaps the
 * bound region (from item frames and player inventories), tracks dirty maps
 * without {@code Long} boxing, and triggers {@link Player#sendMap(MapView)}
 * whenever surface blocks inside a map's footprint change so item-frame
 * displays stay responsive during warps.
 */
final class SpigotMapDisplaySyncer {
    private static final int MAP_SIZE = 128;
    private static final int RESCAN_INTERVAL_TICKS = 100;

    private static final class TrackedMap {
        final MapView view;
        final int step;
        final int originX;
        final int originZ;
        final int maxX;
        final int maxZ;
        final int minZWithBorder;
        int dirtyCount;

        TrackedMap(MapView view, int step, int originX, int originZ) {
            this.view = view;
            this.step = step;
            this.originX = originX;
            this.originZ = originZ;
            this.maxX = originX + MAP_SIZE * step - 1;
            this.maxZ = originZ + MAP_SIZE * step - 1;
            this.minZWithBorder = originZ - step;
        }
    }

    private IntBox box;
    private final List<TrackedMap> overlappingMaps = new ArrayList<>();
    private boolean anyDirty = false;
    private long lastScanTick = -RESCAN_INTERVAL_TICKS;
    private volatile int lastPixelsUpdated = 0;

    SpigotMapDisplaySyncer(IntBox box) {
        this.box = box;
    }

    public void updateBox(IntBox newBox) {
        this.box = newBox;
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
        anyDirty = false;
        for (int id : ids) {
            MapView view = Bukkit.getMap(id);
            if (view == null || view.isLocked() || view.getWorld() == null
                    || !view.getWorld().getUID().equals(world.getUID())) {
                continue;
            }
            int step = 1 << view.getScale().getValue();
            int ox = (view.getCenterX() / step - 64) * step;
            int oz = (view.getCenterZ() / step - 64) * step;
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
        int n = overlappingMaps.size();
        if (n == 0) return;
        for (int i = 0; i < n; i++) {
            TrackedMap tm = overlappingMaps.get(i);
            if (wx >= tm.originX && wx <= tm.maxX && wz >= tm.minZWithBorder && wz <= tm.maxZ) {
                tm.dirtyCount++;
                anyDirty = true;
            }
        }
    }

    public int flushDirtyPixels(World world) {
        if (!anyDirty || overlappingMaps.isEmpty()) {
            anyDirty = false;
            return 0;
        }
        int touched = 0;
        List<Player> players = world.getPlayers();
        int playerCount = players.size();
        for (int i = 0, n = overlappingMaps.size(); i < n; i++) {
            TrackedMap tm = overlappingMaps.get(i);
            int c = tm.dirtyCount;
            tm.dirtyCount = 0;
            if (c > 0 && !tm.view.isLocked()) {
                touched += c;
                for (int p = 0; p < playerCount; p++) {
                    players.get(p).sendMap(tm.view);
                }
            }
        }
        anyDirty = false;
        lastPixelsUpdated = touched;
        return touched;
    }
}
