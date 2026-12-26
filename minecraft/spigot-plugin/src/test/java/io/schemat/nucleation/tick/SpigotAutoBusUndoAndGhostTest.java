package io.schemat.nucleation.tick;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.lang.reflect.Proxy;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.UUID;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.function.Consumer;
import java.util.logging.Logger;
import org.bukkit.Bukkit;
import org.bukkit.Location;
import org.bukkit.Registry;
import org.bukkit.Server;
import org.bukkit.World;
import org.bukkit.block.Block;
import org.bukkit.block.data.BlockData;
import org.bukkit.entity.BlockDisplay;
import org.bukkit.entity.Player;
import org.junit.jupiter.api.AfterEach;
import org.junit.jupiter.api.BeforeAll;
import org.junit.jupiter.api.Test;

/**
 * End-to-end JUnit tests exercising the real {@link SpigotPlacementManager} and
 * {@link SpigotAutoBusWand} ghost preview, cancel cleanup, confirm placement,
 * and {@code /nuc bus undo} restoration (including {@code paintFloor} floor blocks)
 * against a lightweight in-memory Proxy Bukkit world.
 */
final class SpigotAutoBusUndoAndGhostTest {

    @BeforeAll
    static void bootMinimalBukkitRegistryServer() {
        if (Bukkit.getServer() != null) {
            return;
        }
        Logger log = Logger.getLogger("SpigotAutoBusUndoAndGhostTest");
        Server fakeServer = (Server) Proxy.newProxyInstance(
                Server.class.getClassLoader(),
                new Class<?>[]{Server.class},
                (proxy, method, args) -> switch (method.getName()) {
                    case "getLogger" -> log;
                    case "getName" -> "TestServer";
                    case "getVersion", "getBukkitVersion" -> "26.3-TEST";
                    case "getRegistry" -> fakeRegistry((Class<?>) args[0]);
                    default -> defaultReturn(method.getReturnType());
                });
        Bukkit.setServer(fakeServer);
    }

    private static Registry<?> fakeRegistry(Class<?> type) {
        return (Registry<?>) Proxy.newProxyInstance(
                Registry.class.getClassLoader(),
                new Class<?>[]{Registry.class},
                (proxy, method, args) -> switch (method.getName()) {
                    case "get", "getOrThrow" -> type.isInterface()
                            ? Proxy.newProxyInstance(
                                    type.getClassLoader(),
                                    new Class<?>[]{type},
                                    (p, m, a) -> defaultReturn(m.getReturnType()))
                            : null;
                    default -> defaultReturn(method.getReturnType());
                });
    }

    @AfterEach
    void tearDown() {
        SpigotPlacementManager.blockDataParser = SpigotPlacementManager::parseBlockDataSafe;
        SpigotPlacementManager.shutdownAll();
        SpigotAutoBusWand.shutdownAll();
    }

    @Test
    void ghostPreviewCancelDestroysAllEntitiesAndLeavesWorldUntouched() {
        FakeWorld fw = new FakeWorld("test_world");
        for (int x = 0; x <= 5; x++) {
            fw.set(x, 0, 0, "minecraft:stone");
        }
        UUID pid = UUID.randomUUID();
        Player player = fakePlayer(pid, fw.world);
        SpigotPlacementManager.blockDataParser = SpigotAutoBusUndoAndGhostTest::fakeBlockData;

        NucleationBlockGrid busDelta = makePaintedBusDelta(6);

        // 1. Start pinned Auto-Bus ghost preview.
        SpigotPlacementManager.spawnGhostInternal(
                player, "autobus-2b", busDelta, fw.world, 0, 0, 0, true, false);
        assertTrue(SpigotPlacementManager.hasGhost(pid));
        assertTrue(SpigotPlacementManager.hasActiveBusGhost(pid));
        // 12 block displays (6 floor + 6 wire) + 8 bounding-box corners = 20 spawned entities!
        assertEquals(20, SpigotPlacementManager.activeGhostEntityCount(pid));
        assertEquals(20, fw.spawnedDisplays.size());
        assertEquals(20, fw.validDisplayCount());

        // World must remain 100% untouched during preview.
        for (int x = 0; x <= 5; x++) {
            assertEquals("minecraft:stone", fw.get(x, 0, 0));
            assertEquals("minecraft:air", fw.get(x, 1, 0));
        }

        // 2. Run /nuc bus undo while preview is open -> cancels ghost & destroys every display entity!
        SpigotAutoBusWand.cmdUndo(player);
        assertFalse(SpigotPlacementManager.hasGhost(pid));
        assertFalse(SpigotPlacementManager.hasActiveBusGhost(pid));
        assertEquals(0, SpigotPlacementManager.activeGhostEntityCount(pid));
        assertEquals(0, fw.validDisplayCount(), "all BlockDisplay + corner entities must be removed");

        // World still 100% untouched!
        for (int x = 0; x <= 5; x++) {
            assertEquals("minecraft:stone", fw.get(x, 0, 0));
            assertEquals("minecraft:air", fw.get(x, 1, 0));
        }
    }

    @Test
    void confirmWithPaintFloorAndBusUndoRestoresOriginalStoneFloor() {
        FakeWorld fw = new FakeWorld("test_world");
        for (int x = 0; x <= 5; x++) {
            fw.set(x, 0, 0, "minecraft:stone");
            fw.set(x, 0, 1, "minecraft:polished_deepslate"); // adjacent untouched floor
        }
        UUID pid = UUID.randomUUID();
        Player player = fakePlayer(pid, fw.world);
        SpigotPlacementManager.blockDataParser = SpigotAutoBusUndoAndGhostTest::fakeBlockData;

        NucleationBlockGrid busDelta = makePaintedBusDelta(6);

        // 1. Preview -> Confirm commits painted white_wool floor + redstone_wire/repeater!
        SpigotPlacementManager.spawnGhostInternal(
                player, "autobus-1b", busDelta, fw.world, 0, 0, 0, true, false);
        assertEquals(20, fw.validDisplayCount());

        SpigotPlacementManager.confirm(player, false);
        assertFalse(SpigotPlacementManager.hasGhost(pid));
        assertEquals(0, fw.validDisplayCount(), "confirm must destroy preview entities");
        assertEquals(1, SpigotPlacementManager.undoDepth(pid));
        assertTrue(SpigotPlacementManager.topBusUndoSeq(pid) > 0L);

        // Verify painted wool floor & redstone wire were written to world.
        for (int x = 0; x <= 5; x++) {
            assertEquals("minecraft:white_wool", fw.get(x, 0, 0), "painted floor at x=" + x);
            assertEquals(
                    x == 3 ? "minecraft:repeater[delay=1,facing=west]" : "minecraft:redstone_wire",
                    fw.get(x, 1, 0),
                    "wire at x=" + x);
            assertEquals("minecraft:polished_deepslate", fw.get(x, 0, 1), "adjacent floor untouched");
        }

        // 2. Run /nuc bus undo -> reverts committed bus paste & restores original stone floor!
        SpigotAutoBusWand.cmdUndo(player);
        assertEquals(0, SpigotPlacementManager.undoDepth(pid));
        assertEquals(-1L, SpigotPlacementManager.topBusUndoSeq(pid));

        for (int x = 0; x <= 5; x++) {
            assertEquals("minecraft:stone", fw.get(x, 0, 0), "original stone floor restored at x=" + x);
            assertEquals("minecraft:air", fw.get(x, 1, 0), "wire removed at x=" + x);
            assertEquals("minecraft:polished_deepslate", fw.get(x, 0, 1), "adjacent floor still intact");
        }
    }

    @Test
    void playerQuitCleansUpActiveGhostEntitiesAndUndoStack() {
        FakeWorld fw = new FakeWorld("test_world");
        UUID pid = UUID.randomUUID();
        Player player = fakePlayer(pid, fw.world);
        SpigotPlacementManager.blockDataParser = SpigotAutoBusUndoAndGhostTest::fakeBlockData;

        SpigotPlacementManager.spawnGhostInternal(
                player, "autobus-1b", makePaintedBusDelta(4), fw.world, 0, 0, 0, true, false);
        assertTrue(SpigotPlacementManager.hasGhost(pid));
        assertEquals(16, fw.validDisplayCount());

        SpigotPlacementManager.onPlayerQuit(pid);
        assertFalse(SpigotPlacementManager.hasGhost(pid));
        assertEquals(0, fw.validDisplayCount(), "disconnect must destroy all ghost entities");
        assertEquals(0, SpigotPlacementManager.undoDepth(pid));
    }

    // -------------------------------------------------------------------------
    // Minimal Proxy Test Doubles for Bukkit Interfaces (Zero Mocking Deps)
    // -------------------------------------------------------------------------

    private static NucleationBlockGrid makePaintedBusDelta(int length) {
        String[] palette = {
                "minecraft:white_wool",
                "minecraft:redstone_wire",
                "minecraft:repeater[delay=1,facing=west]"
        };
        int[] blocks = new int[length * 2 * 4];
        int p = 0;
        for (int x = 0; x < length; x++) {
            blocks[p++] = x; blocks[p++] = 0; blocks[p++] = 0; blocks[p++] = 0;
            blocks[p++] = x; blocks[p++] = 1; blocks[p++] = 0; blocks[p++] = (x == 3 ? 2 : 1);
        }
        return NucleationBlockGrid.fromBlocks(
                0, 0, 0, length, 2, 1, palette, blocks, "{\"paintFloor\":true,\"routedBits\":1}");
    }

    private static BlockData fakeBlockData(String stateStr) {
        String normalized = (stateStr == null || stateStr.isBlank()) ? "minecraft:air" : stateStr;
        return (BlockData) Proxy.newProxyInstance(
                BlockData.class.getClassLoader(),
                new Class<?>[]{BlockData.class},
                (proxy, method, args) -> switch (method.getName()) {
                    case "getAsString", "toString" -> normalized;
                    case "clone" -> fakeBlockData(normalized);
                    case "equals" -> args[0] instanceof BlockData bd && normalized.equals(bd.getAsString());
                    case "hashCode" -> normalized.hashCode();
                    default -> defaultReturn(method.getReturnType());
                });
    }

    private static final class FakeWorld {
        final String name;
        final Map<String, BlockData> blocks = new HashMap<>();
        final List<AtomicBoolean> spawnedDisplays = new ArrayList<>();
        final World world;

        FakeWorld(String name) {
            this.name = name;
            this.world = (World) Proxy.newProxyInstance(
                    World.class.getClassLoader(),
                    new Class<?>[]{World.class},
                    (proxy, method, args) -> switch (method.getName()) {
                        case "getName" -> name;
                        case "getMinHeight" -> -64;
                        case "getMaxHeight" -> 320;
                        case "getBlockAt" -> fakeBlock((int) args[0], (int) args[1], (int) args[2]);
                        case "spawn" -> spawnFakeDisplay(args);
                        case "equals" -> proxy == args[0];
                        case "hashCode" -> System.identityHashCode(proxy);
                        default -> defaultReturn(method.getReturnType());
                    });
        }

        void set(int x, int y, int z, String state) {
            blocks.put(x + "," + y + "," + z, fakeBlockData(state));
        }

        String get(int x, int y, int z) {
            BlockData bd = blocks.get(x + "," + y + "," + z);
            return bd == null ? "minecraft:air" : bd.getAsString();
        }

        int validDisplayCount() {
            int n = 0;
            for (AtomicBoolean alive : spawnedDisplays) {
                if (alive.get()) n++;
            }
            return n;
        }

        private Block fakeBlock(int x, int y, int z) {
            String key = x + "," + y + "," + z;
            return (Block) Proxy.newProxyInstance(
                    Block.class.getClassLoader(),
                    new Class<?>[]{Block.class},
                    (proxy, method, args) -> switch (method.getName()) {
                        case "getX" -> x;
                        case "getY" -> y;
                        case "getZ" -> z;
                        case "getWorld" -> world;
                        case "getBlockData" -> blocks.getOrDefault(key, fakeBlockData("minecraft:air"));
                        case "setBlockData" -> {
                            blocks.put(key, (BlockData) args[0]);
                            yield null;
                        }
                        default -> defaultReturn(method.getReturnType());
                    });
        }

        @SuppressWarnings("unchecked")
        private Object spawnFakeDisplay(Object[] args) {
            AtomicBoolean valid = new AtomicBoolean(true);
            spawnedDisplays.add(valid);
            BlockDisplay bd = (BlockDisplay) Proxy.newProxyInstance(
                    BlockDisplay.class.getClassLoader(),
                    new Class<?>[]{BlockDisplay.class},
                    (proxy, method, mArgs) -> switch (method.getName()) {
                        case "isValid" -> valid.get();
                        case "remove" -> {
                            valid.set(false);
                            yield null;
                        }
                        default -> defaultReturn(method.getReturnType());
                    });
            if (args.length >= 3 && args[2] instanceof Consumer<?> c) {
                ((Consumer<BlockDisplay>) c).accept(bd);
            }
            return bd;
        }
    }

    private static Player fakePlayer(UUID pid, World world) {
        Player.Spigot spigot = new Player.Spigot() {
            @Override
            public void sendMessage(net.md_5.bungee.api.chat.BaseComponent... components) {}

            @Override
            public void sendMessage(net.md_5.bungee.api.ChatMessageType position,
                                    net.md_5.bungee.api.chat.BaseComponent... components) {}

            @Override
            public void sendMessage(net.md_5.bungee.api.ChatMessageType position,
                                    net.md_5.bungee.api.chat.BaseComponent component) {}
        };
        return (Player) Proxy.newProxyInstance(
                Player.class.getClassLoader(),
                new Class<?>[]{Player.class},
                (proxy, method, args) -> switch (method.getName()) {
                    case "getUniqueId" -> pid;
                    case "isOnline" -> false; // skips sound/spigot-chat packets cleanly during headless test
                    case "getWorld" -> world;
                    case "getLocation" -> new Location(world, 0, 1, 0);
                    case "spigot" -> spigot;
                    case "equals" -> proxy == args[0];
                    case "hashCode" -> pid.hashCode();
                    default -> defaultReturn(method.getReturnType());
                });
    }

    private static Object defaultReturn(Class<?> rt) {
        if (!rt.isPrimitive()) return null;
        if (rt == boolean.class) return false;
        if (rt == int.class) return 0;
        if (rt == long.class) return 0L;
        if (rt == float.class) return 0f;
        if (rt == double.class) return 0.0;
        if (rt == short.class) return (short) 0;
        if (rt == byte.class) return (byte) 0;
        if (rt == char.class) return '\0';
        return null;
    }
}
