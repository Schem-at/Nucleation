package io.schemat.nucleation.tick;

import static org.junit.jupiter.api.Assertions.assertArrayEquals;
import static org.junit.jupiter.api.Assertions.assertEquals;

import io.schemat.nucleation.tick.FollowCheckpoint.Bounds;
import java.lang.reflect.Proxy;
import java.util.ArrayList;
import java.util.List;
import java.util.function.BiFunction;
import org.junit.jupiter.api.Test;

class SavedEntitiesTest {
    private static RegionBackend backend(BiFunction<String, Object[], Object> calls) {
        return (RegionBackend) Proxy.newProxyInstance(RegionBackend.class.getClassLoader(),
                new Class<?>[] {RegionBackend.class}, (p, m, a) -> calls.apply(m.getName(), a));
    }

    private static final RegionBackend RUNNING = backend((name, a) -> switch (name) {
        case "nativeFetchEntitySpecs" -> new String[] {
            "7|minecraft:hopper_minecart|1.500000|1.062500|1.500000|90.000|-1",
            "8|minecraft:minecart|NaN|1.0|2.0|0.000|-1",
            "9|minecraft:villager|3.0|1.0|3.0|0.0|-1",
            "10|minecraft:shulker|NaN|1.1|2.0|0.0|8",
            "11|minecraft:zombie|NaN|1.2|2.0|0.0|10"};
        case "nativeFetchEntities" -> new double[] {
            7, 1.5000000001, 1.0625, 1.5, 0.1, 0, 0, 8, Double.NaN, 1, 2, Double.NaN, 0, 0, 9, 3, 1, 3, 0, 0, 0};
        case "nativeExportAllItems" -> new String[] {
            "minecraft:stone|3|4.5|1.0|4.5|0.0|-0.04|0.0|20|5"};
        case "nativeSetSimBounds" -> true;
        case "nativeDrainExitedMinecarts" -> new String[] {
            "7|1.5|1.0625|1.5|0.1|0.0|0.0|90.000|0:64:minecraft:redstone,4:1:minecraft:stick"};
        default -> throw new AssertionError(name);
    });

    @Test
    void entitiesReturnWhereAndAsTheyWere() {
        SavedEntities saved = SavedEntities.takeFrom(RUNNING, 1, 3700, 100, 60, -20, new Bounds(0, 0, 0, 9, 9, 9));
        assertEquals(3700, saved.dataVersion());
        List<String> added = new ArrayList<>();
        // Auto-Follow moved the region 16 blocks before it stopped.
        saved.addTo(backend((name, a) -> {
            switch (name) {
                case "nativeAddMinecart" -> {
                    added.add(a[1] + "@" + a[2] + " v" + a[5] + " " + String.join("+", (String[]) a[16])
                            + " " + String.join("+", (String[]) a[15]));
                    if (a[1].equals("minecraft:hopper_minecart")) {
                        assertArrayEquals(new int[] {0, 64, 4, 1}, (int[]) a[14]);
                    }
                    return 1;
                }
                case "nativeAddBodyWithPassengers" -> {
                    added.add(a[1] + "@" + a[2]);
                    throw new RuntimeException("no villagers here");
                }
                case "nativeAddItem" -> added.add(a[1] + "x" + a[2] + "@" + a[3] + " delay " + a[9] + " age " + a[10]);
                default -> throw new AssertionError(name);
            }
            return null;
        }), 2, 116, 60, -20, added::add);
        assertEquals(List.of(
                "minecraft:hopper_minecart@-14.4999999999 v0.1  minecraft:redstone+minecraft:stick",
                "minecraft:minecart@NaN vNaN minecraft:shulker+minecraft:zombie ",
                "minecraft:villager@-13.0",
                "minecraft:villager: no villagers here",
                "minecraft:stonex3@-11.5 delay 5 age 20"), added);
    }
}
