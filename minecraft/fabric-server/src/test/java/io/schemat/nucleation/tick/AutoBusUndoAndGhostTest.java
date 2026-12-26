package io.schemat.nucleation.tick;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.util.HashMap;
import java.util.Map;
import java.util.UUID;
import net.minecraft.SharedConstants;
import net.minecraft.core.BlockPos;
import net.minecraft.server.Bootstrap;
import net.minecraft.world.level.levelgen.structure.BoundingBox;
import org.junit.jupiter.api.AfterEach;
import org.junit.jupiter.api.BeforeAll;
import org.junit.jupiter.api.Test;

/**
 * Unit tests for Fabric {@link PlacementGhostManager} and {@link AutoBusWandManager}
 * covering {@code /nuc bus undo} priority resolution, lossless {@code paintFloor}
 * floor-block snapshot &amp; restoration, and disconnect/cleanup invariants.
 */
final class AutoBusUndoAndGhostTest {

    @BeforeAll
    static void bootstrapMinecraftRegistries() {
        SharedConstants.tryDetectVersion();
        Bootstrap.bootStrap();
    }

    @AfterEach
    void cleanup() {
        PlacementGhostManager.resetAllForTest();
        AutoBusWandManager.resetAllForTest();
    }

    @Test
    void paintFloorSnapshotAndRestoreRevertsStoneFloorAndAirWireLosslessly() {
        // World has solid stone floor at y=0 (x=0..7, z=0..6) and air at y=1.
        Map<BlockPos, String> world = new HashMap<>();
        for (int x = 0; x <= 7; x++) {
            for (int z = 0; z <= 6; z++) {
                world.put(new BlockPos(x, 0, z), "minecraft:stone");
            }
        }
        // Unrelated cobblestone pillar at (3, 1, 3) that must survive untouched.
        BlockPos pillar = new BlockPos(3, 1, 3);
        world.put(pillar, "minecraft:cobblestone");

        BoundingBox pasteBox = new BoundingBox(0, 0, 0, 7, 1, 6);

        // 1. Capture pre-paste terrain snapshot using PlacementGhostManager's exact index math.
        String[] snapshot = PlacementGhostManager.captureBoxValues(
                pasteBox,
                String[]::new,
                pos -> world.getOrDefault(pos, "minecraft:air")
        );

        // 2. Apply a 4-bit Auto-Bus delta with paintFloor=true:
        //    overwrites y=0 stone floor with per-lane wool and places y=1 redstone wire/repeaters.
        String[] woolColors = {
                "minecraft:white_wool",
                "minecraft:orange_wool",
                "minecraft:magenta_wool",
                "minecraft:light_blue_wool"
        };
        for (int lane = 0; lane < 4; lane++) {
            int z = lane * 2;
            for (int x = 0; x <= 7; x++) {
                world.put(new BlockPos(x, 0, z), woolColors[lane]);
                world.put(new BlockPos(x, 1, z),
                        x == 4 ? "minecraft:repeater[delay=1,facing=west]" : "minecraft:redstone_wire");
            }
        }
        assertEquals("minecraft:white_wool", world.get(new BlockPos(0, 0, 0)));
        assertEquals("minecraft:light_blue_wool", world.get(new BlockPos(7, 0, 6)));
        assertEquals("minecraft:repeater[delay=1,facing=west]", world.get(new BlockPos(4, 1, 2)));
        assertEquals("minecraft:cobblestone", world.get(pillar));

        // 3. Undo restores EVERY painted floor block to minecraft:stone and EVERY wire/repeater to air.
        int restored = PlacementGhostManager.restoreBoxValues(
                pasteBox,
                snapshot,
                pos -> world.getOrDefault(pos, "minecraft:air"),
                (pos, want) -> {
                    if ("minecraft:air".equals(want)) {
                        world.remove(pos);
                    } else {
                        world.put(pos, want);
                    }
                }
        );

        // 4 lanes * 8 X cells * 2 Y layers (floor + wire) = 64 modified blocks restored.
        assertEquals(64, restored);
        for (int x = 0; x <= 7; x++) {
            for (int z = 0; z <= 6; z++) {
                assertEquals("minecraft:stone", world.get(new BlockPos(x, 0, z)),
                        "floor restored at (" + x + ",0," + z + ")");
                BlockPos above = new BlockPos(x, 1, z);
                if (above.equals(pillar)) {
                    assertEquals("minecraft:cobblestone", world.get(above));
                } else {
                    assertFalse(world.containsKey(above), "wire removed at " + above);
                }
            }
        }
    }

    @Test
    void busUndoDecisionFollowsPinConfirmClearAndDisconnectLifecycle() {
        UUID pid = UUID.randomUUID();
        assertEquals(AutoBusUndoDecision.UndoAction.NONE, AutoBusWandManager.resolveUndoAction(pid));

        // Pin S0 and D0 -> /nuc bus undo should undo pin.
        AutoBusWandManager.addPinForTest(pid, true, new BlockPos(0, 1, 0));
        AutoBusWandManager.addPinForTest(pid, false, new BlockPos(12, 1, 0));
        assertEquals(AutoBusUndoDecision.UndoAction.UNDO_PIN, AutoBusWandManager.resolveUndoAction(pid));

        // Confirm an Auto-Bus paste (bindRegion = false, label = "autobus_4b") -> newer than pins!
        long pasteSeq = AutoBusUndoDecision.nextActionSeq();
        PlacementGhostManager.pushUndoEntryForTest(pid, "autobus_4b", false, pasteSeq);
        assertEquals(pasteSeq, PlacementGhostManager.topBusUndoSeq(pid));
        assertEquals(1, PlacementGhostManager.undoDepth(pid));
        assertEquals(AutoBusUndoDecision.UndoAction.UNDO_BUS_PASTE, AutoBusWandManager.resolveUndoAction(pid));

        // Even if the player clears all pins after confirming, /nuc bus undo STILL reverts the bus paste!
        AutoBusWandManager.clearPinsForTest(pid);
        assertEquals(AutoBusUndoDecision.UndoAction.UNDO_BUS_PASTE, AutoBusWandManager.resolveUndoAction(pid));

        // Pop the bus paste undo entry -> nothing left.
        PlacementGhostManager.popUndoEntryForTest(pid);
        assertEquals(-1L, PlacementGhostManager.topBusUndoSeq(pid));
        assertEquals(AutoBusUndoDecision.UndoAction.NONE, AutoBusWandManager.resolveUndoAction(pid));

        // Non-bus region paste ("my_alu") does NOT get treated as a bus undo entry.
        PlacementGhostManager.pushUndoEntryForTest(pid, "my_alu", true, AutoBusUndoDecision.nextActionSeq());
        assertEquals(-1L, PlacementGhostManager.topBusUndoSeq(pid));
        assertEquals(AutoBusUndoDecision.UndoAction.NONE, AutoBusWandManager.resolveUndoAction(pid));

        // Disconnect clears undo & ghost state completely.
        PlacementGhostManager.onPlayerDisconnect(pid);
        assertEquals(0, PlacementGhostManager.undoDepth(pid));
        assertFalse(PlacementGhostManager.hasActiveGhost(pid));
        assertFalse(PlacementGhostManager.hasActiveBusGhost(pid));
    }

    @Test
    void newerPinAfterBusPasteUndoesPinBeforeBusPaste() {
        UUID pid = UUID.randomUUID();
        PlacementGhostManager.pushUndoEntryForTest(
                pid, "autobus_8b", false, AutoBusUndoDecision.nextActionSeq());
        // Player places a fresh S0 pin after committing the previous bus.
        AutoBusWandManager.addPinForTest(pid, true, new BlockPos(4, 1, 4));

        assertEquals(AutoBusUndoDecision.UndoAction.UNDO_PIN, AutoBusWandManager.resolveUndoAction(pid));
        // Once pins are cleared/undone, the earlier bus paste is still available to undo!
        AutoBusWandManager.clearPinsForTest(pid);
        assertEquals(AutoBusUndoDecision.UndoAction.UNDO_BUS_PASTE, AutoBusWandManager.resolveUndoAction(pid));
    }
}
