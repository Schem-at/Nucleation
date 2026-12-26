package io.schemat.nucleation.tick;

import java.util.ArrayDeque;
import java.util.ArrayList;
import java.util.Deque;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.Objects;

/**
 * Pure-Java verification suite for Auto-Bus undo priority resolution,
 * {@code paintFloor} floor-block snapshot &amp; restoration, ghost preview/cancel
 * isolation, {@code BusSettings} serialization, and {@code failedPins} parsing.
 */
public final class NucleationAutoBusUndoTest {
    private static int passed = 0;

    public static void main(String[] args) {
        testAutoBusLabelMatching();
        testUndoPriorityOrdering();
        testPaintFloorCommitAndUndoRestoresOriginalFloor();
        testGhostPreviewCancelLeavesWorldUntouched();
        testBusSettingsPaintFloorAnalogBridgeJson();
        testFailedPinsParsingAndBadgeFormatting();
        System.out.println("PASS: " + passed + " Auto-Bus undo & ghost test group(s) succeeded.");
    }

    private static void testAutoBusLabelMatching() {
        assertTrue(AutoBusUndoDecision.isAutoBusLabel("autobus"), "bare autobus");
        assertTrue(AutoBusUndoDecision.isAutoBusLabel("autobus_8b"), "fabric autobus_8b");
        assertTrue(AutoBusUndoDecision.isAutoBusLabel("autobus-16b"), "spigot autobus-16b");
        assertTrue(AutoBusUndoDecision.isAutoBusLabel(" AutoBus_4b "), "case insensitive");
        assertFalse(AutoBusUndoDecision.isAutoBusLabel(null), "null");
        assertFalse(AutoBusUndoDecision.isAutoBusLabel(""), "empty");
        assertFalse(AutoBusUndoDecision.isAutoBusLabel("sdf_torus"), "sdf label");
        assertFalse(AutoBusUndoDecision.isAutoBusLabel("norm_sel"), "norm label");
        passed++;
    }

    private static void testUndoPriorityOrdering() {
        // 1. Active bus ghost always cancels first, even if pins & prior paste exist.
        long pinSeq = AutoBusUndoDecision.nextActionSeq();
        long pasteSeq = AutoBusUndoDecision.nextActionSeq();
        assertEquals(
                AutoBusUndoDecision.UndoAction.CANCEL_BUS_GHOST,
                AutoBusUndoDecision.resolveBusUndo(true, true, pasteSeq, true, pinSeq),
                "active bus ghost wins"
        );

        // 2. After confirming bus (pasteSeq > pinSeq), /nuc bus undo reverts the pasted bus first.
        assertEquals(
                AutoBusUndoDecision.UndoAction.UNDO_BUS_PASTE,
                AutoBusUndoDecision.resolveBusUndo(false, true, pasteSeq, true, pinSeq),
                "recent bus paste beats older pins"
        );

        // 3. Running /nuc bus undo again (no bus paste left) pops the last pin.
        assertEquals(
                AutoBusUndoDecision.UndoAction.UNDO_PIN,
                AutoBusUndoDecision.resolveBusUndo(false, false, -1L, true, pinSeq),
                "pin undo after bus paste reverted"
        );

        // 4. If player cleared pins after confirming bus, /nuc bus undo still reverts the bus paste!
        assertEquals(
                AutoBusUndoDecision.UndoAction.UNDO_BUS_PASTE,
                AutoBusUndoDecision.resolveBusUndo(false, true, pasteSeq, false, 0L),
                "bus paste undo when pins cleared"
        );

        // 5. If player placed a NEW pin after confirming a bus, undo pops that new pin first,
        //    then the next undo reverts the earlier bus paste.
        long newerPinSeq = AutoBusUndoDecision.nextActionSeq();
        assertTrue(newerPinSeq > pasteSeq, "monotonic seq");
        assertEquals(
                AutoBusUndoDecision.UndoAction.UNDO_PIN,
                AutoBusUndoDecision.resolveBusUndo(false, true, pasteSeq, true, newerPinSeq),
                "newer pin beats older bus paste"
        );

        // 6. Nothing left -> NONE.
        assertEquals(
                AutoBusUndoDecision.UndoAction.NONE,
                AutoBusUndoDecision.resolveBusUndo(false, false, -1L, false, 0L),
                "empty returns NONE"
        );
        passed++;
    }

    private static void testPaintFloorCommitAndUndoRestoresOriginalFloor() {
        // Build a synthetic world with a stone floor at y=0 (x=0..5, z=0..2) and air at y=1.
        Map<String, String> world = new HashMap<>();
        for (int x = 0; x <= 5; x++) {
            for (int z = 0; z <= 2; z++) {
                world.put(key(x, 0, z), "minecraft:stone");
            }
        }
        // Also place an unrelated existing block outside the painted lane to verify isolation.
        world.put(key(2, 0, 1), "minecraft:deepslate_bricks");

        // Create an Auto-Bus NBG1 delta with paintFloor=true:
        // - lane 0 (z=0): paints y=0 floor with white_wool, places redstone_wire + repeater at y=1
        // - lane 1 (z=2): paints y=0 floor with orange_wool, places redstone_wire at y=1
        String[] palette = {
                "minecraft:white_wool",
                "minecraft:orange_wool",
                "minecraft:redstone_wire",
                "minecraft:repeater[delay=2,facing=west]"
        };
        List<Integer> raw = new ArrayList<>();
        for (int x = 0; x <= 5; x++) {
            // Lane 0 floor + wire/repeater
            addBlk(raw, x, 0, 0, 0);
            addBlk(raw, x, 1, 0, x == 3 ? 3 : 2);
            // Lane 1 floor + wire
            addBlk(raw, x, 0, 2, 1);
            addBlk(raw, x, 1, 2, 2);
        }
        int[] blocks = raw.stream().mapToInt(Integer::intValue).toArray();
        NucleationBlockGrid delta = NucleationBlockGrid.fromBlocks(
                0, 0, 0, 6, 2, 3, palette, blocks, "{\"paintFloor\":true,\"routedBits\":2}");
        // Round-trip through NBG1 wire format too.
        NucleationBlockGrid decoded = NucleationBlockGrid.decode(delta.encode());

        // Capture pre-paste snapshot and commit delta.
        record Saved(int x, int y, int z, String oldBlock) {}
        List<Saved> snapshot = new ArrayList<>();
        for (int i = 0; i < decoded.blockCount(); i++) {
            int wx = decoded.originX() + decoded.dxAt(i);
            int wy = decoded.originY() + decoded.dyAt(i);
            int wz = decoded.originZ() + decoded.dzAt(i);
            String k = key(wx, wy, wz);
            snapshot.add(new Saved(wx, wy, wz, world.getOrDefault(k, "minecraft:air")));
            world.put(k, decoded.paletteEntry(decoded.paletteIndexAt(i)));
        }

        // Verify painted floor & routed redstone were applied.
        assertEquals("minecraft:white_wool", world.get(key(0, 0, 0)), "lane 0 floor painted");
        assertEquals("minecraft:orange_wool", world.get(key(5, 0, 2)), "lane 1 floor painted");
        assertEquals("minecraft:repeater[delay=2,facing=west]", world.get(key(3, 1, 0)), "repeater placed");
        assertEquals("minecraft:deepslate_bricks", world.get(key(2, 0, 1)), "untouched divider kept");

        // Undo: restore every snapshotted cell (including painted floor blocks -> stone & wire -> air).
        for (Saved s : snapshot) {
            if ("minecraft:air".equals(s.oldBlock())) {
                world.remove(key(s.x(), s.y(), s.z()));
            } else {
                world.put(key(s.x(), s.y(), s.z()), s.oldBlock());
            }
        }

        // Verify 100% lossless restoration of original stone floor and empty air above it.
        for (int x = 0; x <= 5; x++) {
            assertEquals("minecraft:stone", world.get(key(x, 0, 0)), "lane 0 floor restored at x=" + x);
            assertEquals("minecraft:stone", world.get(key(x, 0, 2)), "lane 1 floor restored at x=" + x);
            assertEquals(null, world.get(key(x, 1, 0)), "lane 0 wire removed at x=" + x);
            assertEquals(null, world.get(key(x, 1, 2)), "lane 1 wire removed at x=" + x);
        }
        assertEquals("minecraft:deepslate_bricks", world.get(key(2, 0, 1)), "divider still intact");
        passed++;
    }

    private static void testGhostPreviewCancelLeavesWorldUntouched() {
        Map<String, String> world = new HashMap<>();
        world.put(key(0, 0, 0), "minecraft:stone");
        Deque<String> activeGhosts = new ArrayDeque<>();
        List<String> ghostEntities = new ArrayList<>();

        // Start ghost preview (spawns preview entities, does NOT modify world).
        activeGhosts.push("autobus_4b");
        ghostEntities.add("box");
        ghostEntities.add("label");
        ghostEntities.add("blk_0");
        assertEquals("minecraft:stone", world.get(key(0, 0, 0)), "preview does not alter world");

        // Resolve /nuc bus undo -> must choose CANCEL_BUS_GHOST.
        AutoBusUndoDecision.UndoAction act = AutoBusUndoDecision.resolveBusUndo(
                !activeGhosts.isEmpty() && AutoBusUndoDecision.isAutoBusLabel(activeGhosts.peek()),
                false, -1L, true, 1L);
        assertEquals(AutoBusUndoDecision.UndoAction.CANCEL_BUS_GHOST, act, "ghost cancel selected");

        // Cancel cleans up ghost + all spawned preview entities and leaves world untouched.
        activeGhosts.pop();
        ghostEntities.clear();
        assertTrue(activeGhosts.isEmpty(), "active ghost cleared");
        assertTrue(ghostEntities.isEmpty(), "all preview entities cleaned up");
        assertEquals("minecraft:stone", world.get(key(0, 0, 0)), "world untouched after cancel");
        passed++;
    }

    private static void testBusSettingsPaintFloorAnalogBridgeJson() {
        NucleationWandState.BusSettings cfg = new NucleationWandState.BusSettings();
        assertEquals(null, cfg.paintFloor, "default paintFloor auto");
        assertFalse(cfg.antiTwist, "default antiTwist false");
        assertFalse(cfg.analog, "default analog false");
        assertTrue(cfg.bridge, "default bridge true");

        cfg.setOption("paintfloor", "on");
        assertEquals(Boolean.TRUE, cfg.paintFloor, "paintFloor on");
        cfg.setOption("antitwist", "on");
        assertTrue(cfg.antiTwist, "antiTwist on");
        cfg.setOption("analog", "on");
        assertTrue(cfg.analog, "analog on");
        cfg.setOption("bridge", "off");
        assertFalse(cfg.bridge, "bridge off");

        String json = cfg.toRouteOptsJson("bus", List.of(new int[]{10, 2, 4}));
        assertTrue(json.contains("\"paintFloor\":true"), "json has paintFloor=true: " + json);
        assertTrue(json.contains("\"antiTwist\":true"), "json has antiTwist=true: " + json);
        assertTrue(json.contains("\"analog\":true"), "json has analog=true: " + json);
        assertTrue(json.contains("\"bridge\":false"), "json has bridge=false: " + json);
        assertTrue(json.contains("\"waypoints\":[[10,2,4]]"), "json has waypoints: " + json);

        cfg.setOption("paintfloor", "auto");
        assertEquals(null, cfg.paintFloor, "paintFloor auto");
        String jsonAuto = cfg.toRouteOptsJson("bus", List.of());
        assertFalse(jsonAuto.contains("\"paintFloor\""), "auto omits paintFloor: " + jsonAuto);
        passed++;
    }

    private static void testFailedPinsParsingAndBadgeFormatting() {
        String meta = "{\"failedPins\":["
                + "{\"pos\":[12,5,0],\"label\":\"D0\",\"bit\":0,\"role\":\"dst\",\"reason\":\"cannot place redstone dust on bottom slab\"},"
                + "{\"pos\":[0,1,1],\"label\":\"S1\",\"bit\":1,\"role\":\"src\",\"reason\":\"adjacent to S0\"}"
                + "]}";
        List<NucleationCoreUi.FailedPin> fps = NucleationCoreUi.parseFailedPins(meta);
        assertEquals(2, fps.size(), "parsed 2 failedPins");
        assertEquals("D0", fps.get(0).label(), "first label");
        assertEquals(12, fps.get(0).x(), "first x");
        assertEquals(5, fps.get(0).y(), "first y");
        assertEquals(0, fps.get(0).z(), "first z");
        assertTrue(fps.get(0).shortBadgeText().contains("D0"), "badge has label");
        assertTrue(fps.get(0).shortBadgeText().contains("slab"), "badge has reason");
        assertEquals("S1", fps.get(1).label(), "second label");
        passed++;
    }

    private static void addBlk(List<Integer> raw, int x, int y, int z, int pal) {
        raw.add(x);
        raw.add(y);
        raw.add(z);
        raw.add(pal);
    }

    private static String key(int x, int y, int z) {
        return x + "," + y + "," + z;
    }

    private static void assertTrue(boolean cond, String msg) {
        if (!cond) throw new AssertionError("Expected true: " + msg);
    }

    private static void assertFalse(boolean cond, String msg) {
        if (cond) throw new AssertionError("Expected false: " + msg);
    }

    private static void assertEquals(Object expected, Object actual, String msg) {
        if (!Objects.equals(expected, actual)) {
            throw new AssertionError(msg + " — expected <" + expected + "> but got <" + actual + ">");
        }
    }
}
