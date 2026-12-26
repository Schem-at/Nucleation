package io.schemat.nucleation.tick;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.io.IOException;
import java.io.InputStream;
import java.lang.reflect.Modifier;
import java.nio.charset.StandardCharsets;
import java.util.TreeSet;
import java.util.regex.MatchResult;
import java.util.regex.Pattern;
import java.util.stream.Collectors;
import org.junit.jupiter.api.Test;

class SpigotInputTest {
    @Test
    void hugeBoxesDoNotWrapToSmallVolumes() {
        assertEquals(6, IntBox.fromCorners(1, 2, 3, 0, 4, 3).volume());
        int max = 30_000_000;
        assertEquals(60_000_001L * 60_000_001L * 384,
                IntBox.fromCorners(-max, -64, -max, max, 319, max).volume());
        // The span of 2^32 used to wrap to zero.
        assertEquals(1L << 32, IntBox.fromCorners(Integer.MIN_VALUE, 0, 0, Integer.MAX_VALUE, 0, 0).volume());
        assertEquals(Long.MAX_VALUE, IntBox.fromCorners(
                Integer.MIN_VALUE, Integer.MIN_VALUE, Integer.MIN_VALUE,
                Integer.MAX_VALUE, Integer.MAX_VALUE, Integer.MAX_VALUE).volume());
    }

    @Test
    void refusesNumbersThatCannotBeSaved() {
        assertEquals(1.5, SpigotCommand.parseFinite("1.5"));
        for (String bad : new String[] {"NaN", "Infinity", "1e999", "x"}) {
            assertThrows(NumberFormatException.class, () -> SpigotCommand.parseFinite(bad), bad);
        }
    }

    @Test
    void pluginYmlDeclaresExactlyThePermissionsTheCodeChecks() throws IOException, IllegalAccessException {
        String yml;
        try (InputStream in = getClass().getResourceAsStream("/plugin.yml")) {
            yml = new String(in.readAllBytes(), StandardCharsets.UTF_8);
        }
        var declared = Pattern.compile("^  (nucleation\\.[a-z.]+):", Pattern.MULTILINE).matcher(yml)
                .results().map((MatchResult m) -> m.group(1)).collect(Collectors.toCollection(TreeSet::new));
        var used = new TreeSet<String>();
        for (var field : NucleationPermissions.class.getDeclaredFields()) {
            if (Modifier.isStatic(field.getModifiers()) && field.getType() == String.class) {
                field.setAccessible(true);
                if (field.get(null) instanceof String s && s.startsWith("nucleation.")) used.add(s);
            }
        }
        // LuckPerms meta keys rather than permissions, and a node only the Fabric mod has.
        used.removeIf(s -> s.startsWith("nucleation.max-") || s.equals(NucleationPermissions.WORKER));
        assertTrue(used.size() > 5);
        assertEquals(used, declared);
    }
}
