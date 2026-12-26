package io.schemat.nucleation.tick;

import java.util.Arrays;

/**
 * Pure-Java verification suite for {@link NucleationBlockGrid} and {@link NucleationCoreBridge}.
 *
 * <p>Kept zero-dependency to match {@code :common/build.gradle} (which intentionally ships
 * with no external libraries or test frameworks). Run directly via:
 * {@code java -cp common/build/classes/java/main:common/build/classes/java/test io.schemat.nucleation.tick.NucleationBlockGridTest}
 */
public final class NucleationBlockGridTest {
    private static int passed = 0;

    public static void main(String[] args) {
        roundTripPreservesHeaderPaletteBlocksAndMeta();
        emptyGridRoundTrips();
        rejectsInvalidMagicAndTruncationAndBadPaletteIndex();
        isAvailableReturnsFalseWithoutNativeLibrary();
        System.out.println("PASS: " + passed + " test(s) succeeded.");
    }

    private static void roundTripPreservesHeaderPaletteBlocksAndMeta() {
        String[] palette = {
                "minecraft:stone",
                "minecraft:repeater[delay=2,facing=east,locked=false,powered=false]",
                "minecraft:redstone_wire[east=side,north=none,power=15,south=none,west=side]"
        };
        int[] blocks = {
                0, 0, 0, 0,
                3, 1, 2, 1,
                4, 1, 2, 2
        };
        String meta = "{\"blocks\":3,\"format\":\"schematic\",\"note\":\"héllo\"}";
        NucleationBlockGrid original = NucleationBlockGrid.fromBlocks(
                -12, 64, 8,
                5, 2, 3,
                palette,
                blocks,
                meta
        );

        byte[] encoded = original.encode();
        assertEquals('N', (char) encoded[0], "magic[0]");
        assertEquals('B', (char) encoded[1], "magic[1]");
        assertEquals('G', (char) encoded[2], "magic[2]");
        assertEquals('1', (char) encoded[3], "magic[3]");

        NucleationBlockGrid decoded = NucleationBlockGrid.decode(encoded);
        assertEquals(original, decoded, "round-trip equality");
        assertEquals(3, decoded.blockCount(), "blockCount");
        assertEquals(-12, decoded.worldXAt(0), "worldXAt(0)");
        assertEquals(65, decoded.worldYAt(1), "worldYAt(1)");
        assertEquals(10, decoded.worldZAt(2), "worldZAt(2)");
        assertEquals(palette[1], decoded.blockStateAtIndex(1), "blockStateAtIndex(1)");
        assertEquals(meta, decoded.metaJson(), "metaJson");
        passed++;
    }

    private static void emptyGridRoundTrips() {
        NucleationBlockGrid empty = NucleationBlockGrid.fromBlocks(
                0, 0, 0, 0, 0, 0, new String[0], new int[0], null
        );
        NucleationBlockGrid decoded = NucleationBlockGrid.decode(empty.encode());
        assertEquals(0, decoded.blockCount(), "empty blockCount");
        assertTrue(Arrays.equals(new String[0], decoded.palette()), "empty palette");
        assertEquals("{}", decoded.metaJson(), "empty metaJson");
        passed++;
    }

    private static void rejectsInvalidMagicAndTruncationAndBadPaletteIndex() {
        assertThrows(() -> NucleationBlockGrid.decode(new byte[]{1, 2, 3}), "short payload");
        byte[] badMagic = NucleationBlockGrid.fromBlocks(
                0, 0, 0, 0, 0, 0, new String[0], new int[0], "{}"
        ).encode();
        badMagic[0] = 'X';
        assertThrows(() -> NucleationBlockGrid.decode(badMagic), "bad magic");
        assertThrows(() -> NucleationBlockGrid.fromBlocks(
                0, 0, 0, 1, 1, 1, new String[]{"minecraft:stone"}, new int[]{0, 0, 0, 5}, "{}"
        ), "bad palette index");
        for (byte count : new byte[] {0x7F, (byte) 0xFF}) {
            byte[] hugePalette = NucleationBlockGrid.fromBlocks(
                    0, 0, 0, 0, 0, 0, new String[0], new int[0], "{}"
            ).encode();
            Arrays.fill(hugePalette, 28, 31, (byte) 0xFF);
            hugePalette[31] = count;
            assertThrows(() -> NucleationBlockGrid.decode(hugePalette), "palette longer than the payload");
        }
        passed++;
    }

    private static void isAvailableReturnsFalseWithoutNativeLibrary() {
        assertTrue(!NucleationCoreBridge.isAvailable(), "isAvailable should be false without native lib");
        passed++;
    }

    private static void assertTrue(boolean cond, String label) {
        if (!cond) {
            throw new AssertionError("Assertion failed: " + label);
        }
    }

    private static void assertEquals(Object expected, Object actual, String label) {
        if (!java.util.Objects.equals(expected, actual)) {
            throw new AssertionError(label + ": expected <" + expected + "> but got <" + actual + ">");
        }
    }

    private static void assertThrows(Runnable action, String label) {
        try {
            action.run();
        } catch (IllegalArgumentException expected) {
            return;
        }
        throw new AssertionError("Expected IllegalArgumentException for: " + label);
    }
}
