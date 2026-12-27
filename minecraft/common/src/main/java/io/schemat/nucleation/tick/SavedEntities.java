package io.schemat.nucleation.tick;

import java.util.ArrayList;
import java.util.HashMap;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.function.Consumer;

/**
 * The entities of a region loaded from {@code .snbt}, carried over a restart.
 *
 * <p>Blocks, containers and pending ticks of such a region return to the world when it stops, but
 * its minecarts and mobs exist only in the engine; what players see are puppets. Saved with Gson,
 * which is why the fields are plain, and why numbers that can be NaN are strings.
 *
 * <p>The engine does not report a furnace minecart's fuel, a chicken's egg timer, or arrows and
 * wind charges, so those are not carried over.
 */
public final class SavedEntities {
    public static final class Saved {
        String kind;
        String[] pos;
        String[] vel;
        String yaw;
        /** Everything riding on it, however deep the stack. */
        List<String> passengers = new ArrayList<>();
        /** {@code slot, count} pairs and the item in each. */
        List<Integer> slots = new ArrayList<>();
        List<String> items = new ArrayList<>();
    }

    int dataVersion;
    /** World position that the saved coordinates are relative to. */
    int originX, originY, originZ;
    List<Saved> entities = new ArrayList<>();
    /** As returned by {@link RegionBackend#nativeExportAllItems}. */
    List<String> droppedItems = new ArrayList<>();

    /** For Gson. */
    public SavedEntities() {}

    public int dataVersion() {
        return dataVersion;
    }

    /**
     * Reads the entities out of an engine that is about to be destroyed. This removes minecarts
     * that carry items from it: only on their way out does the engine tell what is in them.
     *
     * @param now the region's current bounds, local to the origin
     */
    public static SavedEntities takeFrom(
            RegionBackend backend, long handle, int dataVersion, int originX, int originY, int originZ,
            FollowCheckpoint.Bounds now) {
        SavedEntities out = new SavedEntities();
        out.dataVersion = dataVersion;
        out.originX = originX;
        out.originY = originY;
        out.originZ = originZ;

        Map<String, String[]> parentAndKind = new HashMap<>();
        Map<String, Saved> byId = new LinkedHashMap<>();
        boolean carriesItems = false;
        for (String spec : nonNull(backend.nativeFetchEntitySpecs(handle))) {
            // id|kind|x|y|z|yaw|vehicle
            String[] f = spec.split("\\|");
            if (f.length < 7) {
                continue;
            }
            parentAndKind.put(f[0], new String[] {f[6], f[1]});
            if (f[6].startsWith("-")) {
                Saved e = new Saved();
                e.kind = f[1];
                e.pos = new String[] {f[2], f[3], f[4]};
                e.vel = new String[] {"0.0", "0.0", "0.0"};
                e.yaw = f[5];
                byId.put(f[0], e);
                carriesItems |= f[1].equals("minecraft:chest_minecart") || f[1].equals("minecraft:hopper_minecart");
            } else {
                String root = f[6];
                while (parentAndKind.containsKey(root) && !parentAndKind.get(root)[0].startsWith("-")) {
                    root = parentAndKind.get(root)[0];
                }
                if (byId.containsKey(root)) {
                    byId.get(root).passengers.add(f[1]);
                }
            }
        }
        double[] exact = backend.nativeFetchEntities(handle);
        for (int i = 0; exact != null && i + 6 < exact.length; i += 7) {
            Saved e = byId.get(Integer.toString((int) exact[i]));
            if (e != null) {
                for (int axis = 0; axis < 3; axis++) {
                    e.pos[axis] = Double.toString(exact[i + 1 + axis]);
                    e.vel[axis] = Double.toString(exact[i + 4 + axis]);
                }
            }
        }
        out.droppedItems.addAll(List.of(nonNull(backend.nativeExportAllItems(handle))));

        if (carriesItems) {
            // A one-block region beside the real one, so that every minecart is outside it.
            int x = now.maxX() + 2;
            backend.nativeSetSimBounds(handle, x, now.minY(), now.minZ(), x, now.minY(), now.minZ());
            for (String cart : nonNull(backend.nativeDrainExitedMinecarts(handle))) {
                // id|x|y|z|vx|vy|vz|yaw|slot:count:item,...
                String[] f = cart.split("\\|", 9);
                Saved e = byId.get(f[0]);
                if (e == null || f.length < 9 || f[8].isEmpty()) {
                    continue;
                }
                for (String stack : f[8].split(",")) {
                    String[] s = stack.split(":", 3);
                    e.slots.add(Integer.valueOf(s[0]));
                    e.slots.add(Integer.valueOf(s[1]));
                    e.items.add(s[2]);
                }
            }
        }
        out.entities.addAll(byId.values());
        return out;
    }

    private static String[] nonNull(String[] array) {
        return array != null ? array : new String[0];
    }

    /**
     * Adds the entities to a new engine whose origin is at the given world position.
     *
     * @param skipped told about each entity the engine refused
     */
    public void addTo(RegionBackend backend, long handle, int ox, int oy, int oz, Consumer<String> skipped) {
        double dx = (double) originX - ox;
        double dy = (double) originY - oy;
        double dz = (double) originZ - oz;
        for (Saved e : entities) {
            try {
                double x = Double.parseDouble(e.pos[0]) + dx;
                double y = Double.parseDouble(e.pos[1]) + dy;
                double z = Double.parseDouble(e.pos[2]) + dz;
                double vx = Double.parseDouble(e.vel[0]);
                double vy = Double.parseDouble(e.vel[1]);
                double vz = Double.parseDouble(e.vel[2]);
                String[] passengers = e.passengers.toArray(String[]::new);
                if (e.kind.endsWith("minecart")) {
                    backend.nativeAddMinecart(handle, e.kind, x, y, z, vx, vy, vz, Double.parseDouble(e.yaw),
                            false, vy == 0.0, 0, 0.0, 0.0,
                            e.slots.stream().mapToInt(Integer::intValue).toArray(),
                            e.items.toArray(String[]::new), passengers);
                } else if (e.kind.equals("minecraft:chicken") || e.kind.equals("minecraft:armadillo")) {
                    backend.nativeAddConfinedMob(handle, e.kind, x, y, z, -1);
                } else {
                    // The engine does not report how fast a body moves. This is one at rest.
                    boolean floats = e.kind.endsWith("fireball") || e.kind.equals("minecraft:breeze");
                    double rest = floats ? 0.0 : -0.08 * (double) 0.98f;
                    backend.nativeAddBodyWithPassengers(handle, e.kind, x, y, z, 0.0, rest, 0.0, false, passengers);
                }
            } catch (RuntimeException ex) {
                skipped.accept(e.kind + ": " + ex.getMessage());
            }
        }
        for (String item : droppedItems) {
            try {
                // item|count|x|y|z|vx|vy|vz|age|pickupDelay
                String[] f = item.split("\\|");
                backend.nativeAddItem(handle, f[0], Integer.parseInt(f[1]),
                        Double.parseDouble(f[2]) + dx, Double.parseDouble(f[3]) + dy, Double.parseDouble(f[4]) + dz,
                        Double.parseDouble(f[5]), Double.parseDouble(f[6]), Double.parseDouble(f[7]),
                        Integer.parseInt(f[9]), Integer.parseInt(f[8]), Double.parseDouble(f[6]) == 0.0);
            } catch (RuntimeException ex) {
                skipped.accept("item " + item + ": " + ex.getMessage());
            }
        }
    }
}
