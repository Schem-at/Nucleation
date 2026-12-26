package io.schemat.nucleation.tick;

import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Objects;

/**
 * Pure-Java verification suite for {@link NucleationWandState} and the
 * {@link HudSpriteAssets#ICON_WAYPOINT} sprite/font pack entry.
 */
public final class NucleationWandStateTest {
    private static int passed = 0;

    public static void main(String[] args) throws IOException {
        testWandModeCyclingAndMetadata();
        testWandModeAliases();
        testBusSettingsDefaultsCopyResetAndLabels();
        testBusSettingsSetOptionValidationAndClamping();
        testToRouteOptsJson();
        testFormatToolbarSummary();
        testHudSpriteAssetsIncludesWaypointIcon();
        System.out.println("PASS: " + passed + " test group(s) succeeded.");
    }

    private static void testWandModeCyclingAndMetadata() {
        NucleationWandState.WandMode[] expected = {
                NucleationWandState.WandMode.BUS,
                NucleationWandState.WandMode.PATH,
                NucleationWandState.WandMode.PROBE,
                NucleationWandState.WandMode.STACK,
                NucleationWandState.WandMode.INSPECT
        };
        assertEquals(expected.length, NucleationWandState.WandMode.values().length, "mode count");

        NucleationWandState.WandMode cur = NucleationWandState.WandMode.BUS;
        for (NucleationWandState.WandMode mode : expected) {
            assertEquals(mode, cur, "next() order");
            assertTrue(!mode.id().isBlank(), "blank id");
            assertTrue(!mode.label().isBlank(), "blank label");
            assertTrue(!mode.shortLabel().isBlank(), "blank shortLabel");
            assertTrue(!mode.hint().isBlank(), "blank hint");
            assertTrue(!mode.icon().isEmpty(), "empty icon");
            cur = cur.next();
        }
        assertEquals(NucleationWandState.WandMode.BUS, cur, "next() wrap");

        cur = NucleationWandState.WandMode.BUS;
        for (int i = expected.length - 1; i >= 0; i--) {
            cur = cur.prev();
            assertEquals(expected[i], cur, "prev() order");
        }
        assertEquals(HudSpriteAssets.ICON_BOLT, NucleationWandState.WandMode.BUS.icon(), "bus icon");
        assertEquals(HudSpriteAssets.ICON_WAYPOINT, NucleationWandState.WandMode.PATH.icon(), "path icon");
        assertEquals(HudSpriteAssets.ICON_PROBE, NucleationWandState.WandMode.PROBE.icon(), "probe icon");
        assertEquals(HudSpriteAssets.ICON_CUBE, NucleationWandState.WandMode.STACK.icon(), "stack icon");
        assertEquals(HudSpriteAssets.ICON_COMPASS, NucleationWandState.WandMode.INSPECT.icon(), "inspect icon");
        passed++;
    }

    private static void testWandModeAliases() {
        assertEquals(NucleationWandState.WandMode.BUS, NucleationWandState.WandMode.fromString("bus"), "bus");
        assertEquals(NucleationWandState.WandMode.BUS, NucleationWandState.WandMode.fromString(" ROUTE "), "route");
        assertEquals(NucleationWandState.WandMode.BUS, NucleationWandState.WandMode.fromString("autobus"), "autobus");
        assertEquals(NucleationWandState.WandMode.PATH, NucleationWandState.WandMode.fromString("path"), "path");
        assertEquals(NucleationWandState.WandMode.PATH, NucleationWandState.WandMode.fromString("wp"), "wp");
        assertEquals(NucleationWandState.WandMode.PATH, NucleationWandState.WandMode.fromString("waypoint"), "waypoint");
        assertEquals(NucleationWandState.WandMode.PATH, NucleationWandState.WandMode.fromString("Waypoints"), "waypoints");
        assertEquals(NucleationWandState.WandMode.PROBE, NucleationWandState.WandMode.fromString("probe"), "probe");
        assertEquals(NucleationWandState.WandMode.PROBE, NucleationWandState.WandMode.fromString("prb"), "prb");
        assertEquals(NucleationWandState.WandMode.STACK, NucleationWandState.WandMode.fromString("stack"), "stack");
        assertEquals(NucleationWandState.WandMode.STACK, NucleationWandState.WandMode.fromString("autostack"), "autostack");
        assertEquals(NucleationWandState.WandMode.INSPECT, NucleationWandState.WandMode.fromString("inspect"), "inspect");
        assertEquals(NucleationWandState.WandMode.INSPECT, NucleationWandState.WandMode.fromString("drc"), "drc");
        assertEquals(NucleationWandState.WandMode.INSPECT, NucleationWandState.WandMode.fromString("info"), "info");
        assertEquals(null, NucleationWandState.WandMode.fromString(null), "null");
        assertEquals(null, NucleationWandState.WandMode.fromString("   "), "blank");
        assertEquals(null, NucleationWandState.WandMode.fromString("unknown"), "unknown");
        passed++;
    }

    private static void testBusSettingsDefaultsCopyResetAndLabels() {
        NucleationWandState.BusSettings s = new NucleationWandState.BusSettings();
        assertEquals("minecraft:smooth_stone", s.supportBlock, "default supportBlock");
        assertEquals(true, s.equalize, "default equalize");
        assertEquals(8, s.margin, "default margin");
        assertEquals(13, s.refresh, "default refresh");
        assertEquals(4, s.stairCap, "default stairCap");
        assertEquals("smooth_stone", s.shortBlockLabel(), "short default");
        assertEquals("smooth_stone", s.compactBlockLabel(), "compact default");
        assertEquals(
                List.of("smooth_stone", "white_concrete", "stone", "quartz_block", "iron_block", "wool", "concrete", "terracotta"),
                NucleationWandState.BusSettings.BLOCK_PRESETS,
                "BLOCK_PRESETS"
        );

        NucleationWandState.BusSettings copy = s.copy();
        copy.supportBlock = "wool";
        copy.equalize = false;
        copy.margin = 16;
        assertEquals("minecraft:smooth_stone", s.supportBlock, "copy isolation");
        assertEquals("wool (per-lane)", copy.shortBlockLabel(), "wool short");
        assertEquals("wool*", copy.compactBlockLabel(), "wool compact");

        copy.supportBlock = "concrete";
        assertEquals("concrete (per-lane)", copy.shortBlockLabel(), "concrete short");
        assertEquals("conc*", copy.compactBlockLabel(), "concrete compact");

        copy.supportBlock = "terracotta";
        assertEquals("terra*", copy.compactBlockLabel(), "terracotta compact");
        copy.supportBlock = "rainbow";
        assertEquals("rainb*", copy.compactBlockLabel(), "rainbow compact");

        copy.supportBlock = "minecraft:white_concrete";
        assertEquals("white_concrete", copy.shortBlockLabel(), "white_concrete short");
        assertTrue(copy.compactBlockLabel().length() <= 12, "compact <= 12 chars");
        assertTrue(copy.compactBlockLabel().endsWith("…"), "truncated ellipsis");

        copy.reset();
        assertEquals(s, copy, "reset restores defaults");
        passed++;
    }

    private static void testBusSettingsSetOptionValidationAndClamping() {
        NucleationWandState.BusSettings s = new NucleationWandState.BusSettings();

        assertTrue(s.setOption("block", "quartz_block").contains("quartz_block"), "block confirmation");
        assertEquals("minecraft:quartz_block", s.supportBlock, "block normalized");
        assertTrue(s.setOption("support", "wool").contains("wool (per-lane)"), "support wool");
        assertEquals("wool", s.supportBlock, "family kept bare");
        s.setOption("supportBlock", "minecraft:iron_block");
        assertEquals("minecraft:iron_block", s.supportBlock, "namespaced block");
        s.setOption("block", "rainbow");
        assertEquals("rainbow", s.supportBlock, "rainbow family");

        s.setOption("eq", "off");
        assertEquals(false, s.equalize, "eq off");
        s.setOption("equalize", "true");
        assertEquals(true, s.equalize, "equalize true");

        s.setOption("margin", "1");
        assertEquals(2, s.margin, "margin min clamp");
        assertTrue(s.setOption("margin", "99").contains("clamped"), "margin max clamp msg");
        assertEquals(32, s.margin, "margin max clamp");

        s.setOption("refresh", "2");
        assertEquals(4, s.refresh, "refresh min clamp");
        s.setOption("refresh", "20");
        assertEquals(14, s.refresh, "refresh max clamp");

        s.setOption("stairs", "0");
        assertEquals(1, s.stairCap, "stairCap min clamp");
        s.setOption("stairCap", "50");
        assertEquals(12, s.stairCap, "stairCap max clamp");

        assertThrows(() -> s.setOption("bogus", "1"), "unknown key");
        assertThrows(() -> s.setOption("", "1"), "blank key");
        assertThrows(() -> s.setOption("block", "bad block!"), "invalid block id");
        assertThrows(() -> s.setOption("block", "a:b:c"), "double colon block");
        assertThrows(() -> s.setOption("block", "   "), "blank block");
        assertThrows(() -> s.setOption("equalize", "maybe"), "invalid bool");
        assertThrows(() -> s.setOption("margin", "abc"), "invalid margin int");
        assertThrows(() -> s.setOption("refresh", "3.5"), "float refresh");
        assertThrows(() -> s.setOption("staircap", ""), "blank staircap");
        passed++;
    }

    private static void testToRouteOptsJson() {
        NucleationWandState.BusSettings s = new NucleationWandState.BusSettings();
        String noWp = s.toRouteOptsJson("bus", List.of());
        assertEquals(
                "{\"equalize\":true,\"margin\":8,\"refresh\":13,\"stairCap\":4,\"prefix\":\"bus\",\"supportBlock\":\"minecraft:smooth_stone\"}",
                noWp,
                "exact JSON without waypoints"
        );
        Map<?, ?> parsedNoWp = (Map<?, ?>) NucleationCoreUi.parseJson(noWp);
        assertTrue(!parsedNoWp.containsKey("waypoints"), "waypoints omitted when empty");

        String nullWp = s.toRouteOptsJson(" ", null);
        assertTrue(nullWp.contains("\"prefix\":\"bus\""), "blank prefix defaults to bus");
        assertTrue(!nullWp.contains("waypoints"), "waypoints omitted when null");

        s.supportBlock = "wool";
        s.equalize = false;
        s.margin = 99;
        String withWp = s.toRouteOptsJson("alu\"1", List.of(new int[]{1, 64, -2}, new int[]{10, 66, 3}));
        Map<?, ?> parsed = (Map<?, ?>) NucleationCoreUi.parseJson(withWp);
        assertEquals(Boolean.FALSE, parsed.get("equalize"), "equalize");
        assertEquals(32L, parsed.get("margin"), "margin clamped in json");
        assertEquals("alu\"1", parsed.get("prefix"), "escaped prefix");
        assertEquals("wool", parsed.get("supportBlock"), "supportBlock");
        List<?> wps = (List<?>) parsed.get("waypoints");
        assertEquals(2, wps.size(), "waypoint count");
        assertEquals(List.of(1L, 64L, -2L), wps.get(0), "wp 0");
        assertEquals(List.of(10L, 66L, 3L), wps.get(1), "wp 1");
        passed++;
    }

    private static void testFormatToolbarSummary() {
        NucleationWandState.BusSettings s = new NucleationWandState.BusSettings();
        assertEquals("smooth_stone · eq · m8 · 4S·2W·4D", s.formatToolbarSummary(4, 2, 4), "summary with waypoints");
        s.supportBlock = "wool";
        s.equalize = false;
        assertEquals("wool* · no-eq · m8 · 0S·0D", s.formatToolbarSummary(0, 0, 0), "summary without waypoints");
        assertEquals("wool* · no-eq · m8 · 0S·0D", s.formatToolbarSummary(-1, -2, -3), "negative counts clamped");
        passed++;
    }

    private static void testHudSpriteAssetsIncludesWaypointIcon() throws IOException {
        assertEquals("\uE01A", HudSpriteAssets.ICON_WAYPOINT, "ICON_WAYPOINT codepoint");

        Map<String, byte[]> entries = new LinkedHashMap<>();
        HudSpriteAssets.addPackEntries(entries);
        assertEquals(5, entries.size(), "pack entry count");

        byte[] hudJsonBytes = entries.get("assets/nucleation/font/hud.json");
        assertTrue(hudJsonBytes != null && hudJsonBytes.length > 0, "hud.json missing");
        String hudJson = new String(hudJsonBytes, StandardCharsets.UTF_8);
        Map<?, ?> root = (Map<?, ?>) NucleationCoreUi.parseJson(hudJson);
        List<?> providers = (List<?>) root.get("providers");
        boolean foundWaypoint = false;
        for (Object p : providers) {
            if (p instanceof Map<?, ?> map && "nucleation:font/hud_icons.png".equals(map.get("file"))) {
                List<?> chars = (List<?>) map.get("chars");
                assertEquals(1, chars.size(), "single row in hud_icons.png");
                String row = String.valueOf(chars.get(0));
                foundWaypoint = row.contains(HudSpriteAssets.ICON_WAYPOINT);
                assertEquals(11, row.length(), "11 icon glyphs");
            }
        }
        assertTrue(foundWaypoint, "hud.json must include ICON_WAYPOINT (\\uE01A)");

        for (Map.Entry<String, byte[]> e : entries.entrySet()) {
            if (e.getKey().endsWith(".png")) {
                byte[] png = e.getValue();
                assertTrue(png != null && png.length >= 33, e.getKey() + " too short");
                assertEquals((byte) 0x89, png[0], e.getKey() + " png sig[0]");
                assertEquals((byte) 'P', png[1], e.getKey() + " png sig[1]");
                assertEquals((byte) 'N', png[2], e.getKey() + " png sig[2]");
                assertEquals((byte) 'G', png[3], e.getKey() + " png sig[3]");
                assertEquals((byte) 0x0D, png[4], e.getKey() + " png sig[4]");
                assertEquals((byte) 0x0A, png[5], e.getKey() + " png sig[5]");
                assertEquals((byte) 0x1A, png[6], e.getKey() + " png sig[6]");
                assertEquals((byte) 0x0A, png[7], e.getKey() + " png sig[7]");
            }
        }

        byte[] iconsPng = entries.get("assets/nucleation/textures/font/hud_icons.png");
        assertEquals(18 * 11, readIntBE(iconsPng, 16), "icons png width");
        assertEquals(18, readIntBE(iconsPng, 20), "icons png height");
        passed++;
    }

    private static int readIntBE(byte[] b, int off) {
        return ((b[off] & 0xFF) << 24)
                | ((b[off + 1] & 0xFF) << 16)
                | ((b[off + 2] & 0xFF) << 8)
                | (b[off + 3] & 0xFF);
    }

    private static void assertTrue(boolean cond, String label) {
        if (!cond) {
            throw new AssertionError("Assertion failed: " + label);
        }
    }

    private static void assertEquals(Object expected, Object actual, String label) {
        if (!Objects.equals(expected, actual)) {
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
