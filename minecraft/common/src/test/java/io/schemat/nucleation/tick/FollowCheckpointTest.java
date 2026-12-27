package io.schemat.nucleation.tick;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertTrue;

import io.schemat.nucleation.tick.FollowCheckpoint.Bounds;
import java.lang.reflect.Proxy;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.Objects;
import java.util.TreeMap;
import org.junit.jupiter.api.Test;

/**
 * Drives {@link FollowCheckpoint} with a stand-in for the engine that keeps the two maps the bug
 * was about: what is simulated, and what the world was last told. {@code AutoFollowRewindTest} in
 * the Fabric module does the same with the real one.
 */
class FollowCheckpointTest {
    private static final String MACHINE = "slime_block";

    /** A row of blocks along x; y and z are always 0. */
    private static final class World implements FollowCheckpoint.Host<String> {
        final Map<Integer, String> blocks = new TreeMap<>();

        @Override public String get(int x, int y, int z) { return blocks.getOrDefault(x, "air"); }
        @Override public void set(int x, int y, int z, String s) {
            if (s.equals("air")) blocks.remove(x); else blocks.put(x, s);
        }
        @Override public String air() { return "air"; }
        @Override public boolean isReplaceable(String s) { return s.equals("air") || s.equals("water"); }
        @Override public String describe(String s) { return s; }
        @Override public void forEachBlock(Bounds b, FollowCheckpoint.Visitor<String> v) {
            blocks.forEach((x, s) -> { if (b.contains(x, 0, 0)) v.visit(x, 0, 0, s); });
        }
    }

    private static final class Engine {
        final World world;
        final FollowCheckpoint<String> checkpoint = new FollowCheckpoint<>();
        Map<Integer, String> sim = new HashMap<>();
        Map<Integer, String> flushed = new HashMap<>();
        Map<Integer, String> saved;
        Bounds bounds;
        final RegionBackend backend = (RegionBackend) Proxy.newProxyInstance(
                RegionBackend.class.getClassLoader(), new Class<?>[] {RegionBackend.class}, (p, m, a) -> {
                    switch (m.getName()) {
                        case "nativeSetSimBounds" -> {
                            bounds = new Bounds((int) a[1], 0, 0, (int) a[4], 0, 0);
                            flushed.keySet().removeIf(x -> !bounds.contains(x, 0, 0));
                            return true;
                        }
                        case "nativeIngestHostBlockQuiet" -> {
                            sim.put((int) a[1], (String) a[4]);
                            flushed.put((int) a[1], (String) a[4]);
                            return null;
                        }
                        case "nativeSaveCheckpoint" -> { saved = new HashMap<>(sim); return 5L; }
                        case "nativeRestoreCheckpoint" -> { sim = new HashMap<>(saved); return 5L; }
                        default -> throw new AssertionError(m.getName());
                    }
                });

        Engine(World world, int min, int max) {
            this.world = world;
            this.bounds = new Bounds(min, 0, 0, max, 0, 0);
            world.forEachBlock(bounds, (x, y, z, s) -> { sim.put(x, s); flushed.put(x, s); });
        }

        void save() {
            backend.nativeSaveCheckpoint(1);
            checkpoint.saved(bounds);
        }

        void moveTo(int min, int max) {
            Bounds old = bounds;
            backend.nativeSetSimBounds(1, min, 0, 0, max, 0, 0);
            world.forEachBlock(bounds, (x, y, z, s) -> {
                if (!old.contains(x, 0, 0)) {
                    checkpoint.annexed(x, 0, 0, s, world.isReplaceable(s));
                    backend.nativeIngestHostBlockQuiet(1, x, 0, 0, s);
                }
            });
        }

        void simulate(int from, int to) {
            sim.put(to, Objects.requireNonNull(sim.remove(from)));
            flush();
        }

        void flush() {
            for (int x = bounds.minX(); x <= bounds.maxX(); x++) {
                String now = sim.getOrDefault(x, "air");
                if (!now.equals(flushed.getOrDefault(x, "air"))) {
                    flushed.put(x, now);
                    world.set(x, 0, 0, now);
                }
            }
        }

        void rewind() {
            if (checkpoint.hasMoved(bounds)) {
                var restored = checkpoint.restore(backend, 1, bounds, world);
                assertEquals(5L, restored.tick());
                assertEquals(bounds, restored.bounds());
            } else {
                backend.nativeRestoreCheckpoint(1);
            }
            flush();
        }
    }

    private static World worldOf(Map<Integer, String> blocks) {
        World w = new World();
        w.blocks.putAll(blocks);
        return w;
    }

    @Test
    void terrainInFrontOfAMovedRegionSurvives() {
        World world = worldOf(Map.of(2, MACHINE, 20, "stone", 25, "water", 60, "stone"));
        Engine e = new Engine(world, 0, 15);
        e.save();
        e.moveTo(0, 31);
        e.simulate(2, 18);
        e.moveTo(16, 47);
        e.simulate(18, 40);
        e.rewind();
        assertEquals(Map.of(2, MACHINE, 20, "stone", 25, "water", 60, "stone"), world.blocks);
        assertEquals(new Bounds(0, 0, 0, 15, 0, 0), e.bounds);
    }

    @Test
    void terrainTheMachinePushedReturns() {
        World world = worldOf(Map.of(2, MACHINE, 20, "stone"));
        Engine e = new Engine(world, 0, 15);
        e.save();
        e.moveTo(0, 31);
        e.simulate(20, 30);
        e.simulate(2, 20);
        e.moveTo(16, 47);
        e.rewind();
        assertEquals(Map.of(2, MACHINE, 20, "stone"), world.blocks);
    }

    @Test
    void blocksBuiltWhereTheRegionHadBeenSurviveEveryRewind() {
        World world = worldOf(Map.of(2, MACHINE));
        Engine e = new Engine(world, 0, 15);
        e.save();
        e.moveTo(0, 31);
        e.simulate(2, 28);
        e.moveTo(16, 47);
        world.blocks.put(2, "diamond_block");
        world.blocks.put(7, "chest");
        world.blocks.put(9, "water");
        e.rewind();
        assertEquals(Map.of(2, "diamond_block", 7, "chest"), world.blocks);
        e.rewind();
        assertEquals(Map.of(2, "diamond_block", 7, "chest"), world.blocks);
    }

    @Test
    void aRegionThatCameBackKeepsWhatWasBuiltMeanwhile() {
        World world = worldOf(Map.of(2, MACHINE));
        Engine e = new Engine(world, 0, 15);
        e.save();
        e.moveTo(0, 31);
        e.simulate(2, 28);
        e.moveTo(16, 31);
        world.blocks.put(7, "chest");
        e.moveTo(0, 31);
        e.simulate(28, 3);
        e.moveTo(0, 15);
        assertTrue(e.checkpoint.hasMoved(e.bounds), "same box, but not the same contents");
        e.rewind();
        assertEquals(Map.of(2, MACHINE, 7, "chest"), world.blocks);
    }

    @Test
    void aRegionThatStayedIsRestoredTheOrdinaryWay() {
        FollowCheckpoint<String> c = new FollowCheckpoint<>();
        Bounds b = new Bounds(0, 0, 0, 9, 9, 9);
        assertFalse(c.hasMoved(b), "no checkpoint");
        c.saved(b);
        assertFalse(c.hasMoved(b));
        assertTrue(c.hasMoved(new Bounds(0, 0, 0, 25, 9, 9)));
        c.forget();
        assertFalse(c.hasMoved(new Bounds(0, 0, 0, 25, 9, 9)));
    }

    @Test
    void tooMuchTerrainDropsTheCheckpoint() {
        FollowCheckpoint<String> c = new FollowCheckpoint<>();
        c.saved(new Bounds(0, 0, 0, 0, 0, 0));
        int n = 0;
        while (c.annexed(1 + (n & 255), n >> 16, n >> 8 & 255, "stone", false)) {
            n++;
        }
        assertEquals(FollowCheckpoint.MAX_BLOCKS, n);
        assertFalse(c.hasMoved(new Bounds(5, 5, 5, 5, 5, 5)));
    }

    @Test
    void negativeCoordinatesRoundTrip() {
        World world = worldOf(Map.of(-1, MACHINE, -17, "stone", -33, "dirt"));
        Engine e = new Engine(world, -8, -1);
        e.save();
        e.moveTo(-40, -1);
        e.simulate(-1, -20);
        e.rewind();
        assertEquals(Map.of(-1, MACHINE, -17, "stone", -33, "dirt"), world.blocks);
        assertEquals(List.of(-33, -17, -1), List.copyOf(world.blocks.keySet()));
    }
}
