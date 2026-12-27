package io.schemat.nucleation.tick;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertTrue;

import io.schemat.nucleation.tick.FollowCheckpoint.Bounds;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.util.ArrayList;
import java.util.List;
import java.util.Map;
import java.util.TreeMap;
import org.junit.jupiter.api.AfterEach;
import org.junit.jupiter.api.BeforeAll;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.condition.EnabledIfSystemProperty;

/** Moves, rewinds and restarts regions with the real engine and a map in place of the world. */
@EnabledIfSystemProperty(named = "nucleation.native.path", matches = ".+")
class RegionLifecycleEngineTest {
    private static final int DATA_VERSION = 4671;
    private static final RegionBackend ENGINE = LocalJniBackend.INSTANCE;

    private final List<Long> handles = new ArrayList<>();

    @BeforeAll
    static void load() {
        NativeTickBridge.ensureLoaded();
    }

    @AfterEach
    void destroy() {
        handles.forEach(ENGINE::nativeDestroy);
    }

    /** Blocks along x, at y = z = 0. */
    private static final class World implements FollowCheckpoint.Host<String> {
        final Map<Integer, String> blocks = new TreeMap<>();

        @Override public String get(int x, int y, int z) { return blocks.getOrDefault(x, air()); }
        @Override public void set(int x, int y, int z, String s) {
            if (s.equals(air())) blocks.remove(x); else blocks.put(x, s);
        }
        @Override public String air() { return "minecraft:air"; }
        @Override public boolean isReplaceable(String s) { return s.equals(air()) || s.startsWith("minecraft:water"); }
        @Override public String describe(String s) { return s; }
        @Override public void forEachBlock(Bounds b, FollowCheckpoint.Visitor<String> v) {
            blocks.forEach((x, s) -> { if (b.contains(x, 0, 0)) v.visit(x, 0, 0, s); });
        }
    }

    private long create(int size, String... blocks) {
        int[] cells = new int[blocks.length / 2 * 4];
        String[] palette = new String[blocks.length / 2 + 1];
        palette[0] = "minecraft:air";
        for (int i = 0; i < blocks.length / 2; i++) {
            cells[i * 4] = Integer.parseInt(blocks[2 * i]);
            palette[i + 1] = blocks[2 * i + 1];
            cells[i * 4 + 3] = i + 1;
        }
        long h = ENGINE.nativeCreate(new int[] {0, 0, 0, size, 4, 4, DATA_VERSION}, palette, cells,
                new int[0], new int[0], new int[0], new String[0], new int[0], new String[0], new int[0]);
        handles.add(h);
        return h;
    }

    /** Writes the engine's blocks to the world, as RegionEngine does after a restore. */
    private static void flush(long h, World world) {
        ByteBuffer buf = ByteBuffer.allocateDirect(1 << 20).order(ByteOrder.nativeOrder());
        assertEquals(0, ENGINE.nativeStepIntoBuffer(h, 0, false, true, true, buf));
        String[] palette = ENGINE.nativeFetchPaletteSince(h, 0);
        int n = (int) buf.getLong(72);
        for (int i = 0; i < n; i++) {
            int at = NativeTickBridge.BUFFER_HEADER_BYTES + i * 16;
            if (buf.getInt(at + 4) == 0 && buf.getInt(at + 8) == 0) {
                world.set(buf.getInt(at), 0, 0, palette[buf.getInt(at + 12)]);
            }
        }
    }

    /** Changes a block in the engine and in the world. */
    private static void edit(long h, World world, int x, String state) {
        ENGINE.nativeSetBlock(h, x, 0, 0, state);
        world.set(x, 0, 0, state);
    }

    private static void follow(long h, World world, FollowCheckpoint<String> cp, Bounds from, Bounds to) {
        assertTrue(ENGINE.nativeSetSimBounds(h, to.minX(), 0, 0, to.maxX(), 3, 3));
        world.forEachBlock(to, (x, y, z, s) -> {
            if (!from.contains(x, y, z)) {
                cp.annexed(x, y, z, s, world.isReplaceable(s));
                ENGINE.nativeIngestHostBlockQuiet(h, x, y, z, s);
            }
        });
    }

    @Test
    void rewindingAMovedRegionKeepsTheWorld() {
        World world = new World();
        world.blocks.putAll(Map.of(2, "minecraft:slime_block", 20, "minecraft:stone", 40, "minecraft:dirt",
                70, "minecraft:stone"));
        Bounds home = new Bounds(0, 0, 0, 15, 3, 3);
        Bounds wide = new Bounds(0, 0, 0, 31, 3, 3);
        Bounds away = new Bounds(16, 0, 0, 47, 3, 3);
        long h = create(16, "2", "minecraft:slime_block");
        flush(h, world);
        FollowCheckpoint<String> cp = new FollowCheckpoint<>();
        ENGINE.nativeSaveCheckpoint(h);
        cp.saved(home);

        follow(h, world, cp, home, wide);
        // The machine drives through the stone.
        edit(h, world, 2, "minecraft:air");
        edit(h, world, 20, "minecraft:slime_block");
        follow(h, world, cp, wide, away);
        edit(h, world, 40, "minecraft:air");
        world.blocks.put(5, "minecraft:chest[facing=north,type=single,waterlogged=false]");
        assertEquals(List.of(5, 20, 70), List.copyOf(world.blocks.keySet()));

        for (int i = 0; i < 2; i++) {
            Bounds now = i == 0 ? away : home;
            if (cp.hasMoved(now)) {
                assertEquals(home, cp.restore(ENGINE, h, now, world).bounds());
            } else {
                ENGINE.nativeRestoreCheckpoint(h);
            }
            flush(h, world);
            assertEquals(Map.of(
                    2, "minecraft:slime_block",
                    5, "minecraft:chest[facing=north,type=single,waterlogged=false]",
                    20, "minecraft:stone", 40, "minecraft:dirt", 70, "minecraft:stone"), world.blocks);
        }
    }

    @Test
    void entitiesSurviveARestart() {
        String snbt = "{size:[8,3,4],DataVersion:4671,palette:[{Name:\"minecraft:stone\"},"
                + "{Name:\"minecraft:rail\",Properties:{shape:\"east_west\",waterlogged:\"false\"}}],"
                + "blocks:[{pos:[1,0,1],state:0},{pos:[2,0,1],state:0},{pos:[5,0,1],state:0},{pos:[1,1,1],state:1},"
                + "{pos:[2,1,1],state:1}],entities:["
                + "{pos:[1.5d,1.0625d,1.5d],blockPos:[1,1,1],nbt:{id:\"minecraft:chest_minecart\",Items:["
                + "{Slot:3b,id:\"minecraft:redstone\",count:17}]}}]}";
        long[] meta = ENGINE.nativeCreateFromSnbt(snbt, 0, 0, 0);
        handles.add(meta[0]);
        String[] before = ENGINE.nativeFetchEntitySpecs(meta[0]);
        assertEquals(1, before.length);
        SavedEntities saved = SavedEntities.takeFrom(
                ENGINE, meta[0], (int) meta[4], 100, 60, 100, new Bounds(0, 0, 0, 7, 2, 3));

        // Same world position, in a region that starts one block further west.
        long fresh = create(9, "2", "minecraft:stone", "3", "minecraft:stone");
        List<String> skipped = new ArrayList<>();
        saved.addTo(ENGINE, fresh, 99, 60, 100, skipped::add);
        assertEquals(List.of(), skipped);
        SavedEntities again = SavedEntities.takeFrom(
                ENGINE, fresh, DATA_VERSION, 99, 60, 100, new Bounds(0, 0, 0, 8, 3, 3));
        assertEquals(1, again.entities.size());
        SavedEntities.Saved cart = again.entities.get(0);
        assertEquals("minecraft:chest_minecart", cart.kind);
        assertEquals("2.5", cart.pos[0]);
        assertEquals("1.0625", cart.pos[1]);
        assertEquals(List.of(3, 17), cart.slots);
        assertEquals(List.of("minecraft:redstone"), cart.items);
    }

    @Test
    void theGrantedHistoryIsWhatTheEngineKeeps() {
        long h = create(4, "0", "minecraft:stone");
        ENGINE.nativeSetHistoryRecording(h, true, HistoryLimits.capacity(512, 4, 4, 4, 40, 512));
        ByteBuffer buf = ByteBuffer.allocateDirect(1 << 20).order(ByteOrder.nativeOrder());
        ENGINE.nativeStepIntoBuffer(h, 100, false, true, false, buf);
        assertEquals(40, ENGINE.nativeGetHistoryInfo(h)[1]);
    }
}
