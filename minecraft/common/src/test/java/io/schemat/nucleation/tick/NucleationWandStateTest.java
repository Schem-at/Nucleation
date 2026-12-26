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
        testHudSlotDockAndToolIconAssets();
        testWandItemAssets();
        testResolveBlockAtlasSprite();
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
        assertEquals("wand_bus", NucleationWandState.WandMode.BUS.itemModelId(), "bus model id");
        assertEquals("wand_path", NucleationWandState.WandMode.PATH.itemModelId(), "path model id");
        assertEquals("wand_probe", NucleationWandState.WandMode.PROBE.itemModelId(), "probe model id");
        assertEquals("wand_stack", NucleationWandState.WandMode.STACK.itemModelId(), "stack model id");
        assertEquals("wand_inspect", NucleationWandState.WandMode.INSPECT.itemModelId(), "inspect model id");
        assertEquals(HudSpriteAssets.TOOL_BUS, NucleationWandState.WandMode.BUS.toolIcon(), "bus tool icon");
        assertEquals(HudSpriteAssets.TOOL_WP, NucleationWandState.WandMode.PATH.toolIcon(), "path tool icon");
        assertEquals(HudSpriteAssets.TOOL_PROBE, NucleationWandState.WandMode.PROBE.toolIcon(), "probe tool icon");
        assertEquals(HudSpriteAssets.TOOL_STACK, NucleationWandState.WandMode.STACK.toolIcon(), "stack tool icon");
        assertEquals(HudSpriteAssets.TOOL_INSPECT, NucleationWandState.WandMode.INSPECT.toolIcon(), "inspect tool icon");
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

        assertEquals(null, s.paintFloor, "default paintFloor auto");
        assertEquals("AUTO", s.paintFloorLabel(), "default paintFloorLabel");
        assertTrue(s.setOption("paintfloor", "on").contains("on"), "paintFloor on");
        assertEquals(Boolean.TRUE, s.paintFloor, "paintFloor true");
        s.setOption("floor", "off");
        assertEquals(Boolean.FALSE, s.paintFloor, "paintFloor false");
        s.setOption("paint_floor", "auto");
        assertEquals(null, s.paintFloor, "paintFloor auto");

        assertEquals(false, s.antiTwist, "default antiTwist");
        assertTrue(s.setOption("antitwist", "on").contains("on"), "antiTwist on");
        assertEquals(true, s.antiTwist, "antiTwist true");
        s.setOption("twist", "off");
        assertEquals(false, s.antiTwist, "antiTwist false");

        assertEquals(false, s.analog, "default analog");
        assertTrue(s.setOption("analog", "on").contains("on"), "analog on");
        assertEquals(true, s.analog, "analog true");
        s.setOption("hex", "off");
        assertEquals(false, s.analog, "analog off via hex");

        assertEquals(true, s.bridge, "default bridge");
        assertTrue(s.setOption("bridge", "off").contains("off"), "bridge off");
        assertEquals(false, s.bridge, "bridge false");
        s.setOption("3d", "on");
        assertEquals(true, s.bridge, "bridge on via 3d");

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
        s.paintFloor = Boolean.TRUE;
        s.antiTwist = true;
        s.analog = true;
        s.bridge = false;
        String withWp = s.toRouteOptsJson("alu\"1", List.of(new int[]{1, 64, -2}, new int[]{10, 66, 3}));
        Map<?, ?> parsed = (Map<?, ?>) NucleationCoreUi.parseJson(withWp);
        assertEquals(Boolean.FALSE, parsed.get("equalize"), "equalize");
        assertEquals(32L, parsed.get("margin"), "margin clamped in json");
        assertEquals("alu\"1", parsed.get("prefix"), "escaped prefix");
        assertEquals("wool", parsed.get("supportBlock"), "supportBlock");
        assertEquals(Boolean.TRUE, parsed.get("paintFloor"), "paintFloor");
        assertEquals(Boolean.TRUE, parsed.get("antiTwist"), "antiTwist");
        assertEquals(Boolean.TRUE, parsed.get("analog"), "analog");
        assertEquals(Boolean.FALSE, parsed.get("bridge"), "bridge");

        // Verify parseFailedPins DTO round-trip
        List<NucleationCoreUi.FailedPin> fps = NucleationCoreUi.parseFailedPins(
                "{\"failedPins\":[{\"pos\":[12,5,0],\"label\":\"D0\",\"bit\":0,\"role\":\"dst\",\"reason\":\"bottom slab\"}]}");
        assertEquals(1, fps.size(), "failedPins count");
        assertEquals(12, fps.get(0).x(), "failedPin x");
        assertEquals("D0", fps.get(0).label(), "failedPin label");
        assertTrue(fps.get(0).shortBadgeText().contains("D0"), "shortBadgeText");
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
        assertEquals(8, entries.size(), "pack entry count");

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

    private static void testHudSlotDockAndToolIconAssets() throws IOException {
        assertEquals(18, HudSpriteAssets.SLOT_ADVANCE, "SLOT_ADVANCE");
        assertEquals(14, HudSpriteAssets.TOOL_ADVANCE, "TOOL_ADVANCE");
        assertEquals(8, HudSpriteAssets.ATLAS_SPRITE_ADVANCE, "ATLAS_SPRITE_ADVANCE");
        assertEquals(5, HudSpriteAssets.DIV_ADVANCE, "DIV_ADVANCE");
        assertEquals("\uE040", HudSpriteAssets.SLOT_IDLE, "SLOT_IDLE");
        assertEquals("\uE041", HudSpriteAssets.SLOT_ACTIVE, "SLOT_ACTIVE");
        assertEquals("\uE042", HudSpriteAssets.SLOT_SWATCH, "SLOT_SWATCH");
        assertEquals("\uE043", HudSpriteAssets.SLOT_DIV, "SLOT_DIV");
        assertEquals("\uE050", HudSpriteAssets.TOOL_BUS, "TOOL_BUS");
        assertEquals("\uE051", HudSpriteAssets.TOOL_WP, "TOOL_WP");
        assertEquals("\uE052", HudSpriteAssets.TOOL_PROBE, "TOOL_PROBE");
        assertEquals("\uE053", HudSpriteAssets.TOOL_STACK, "TOOL_STACK");
        assertEquals("\uE054", HudSpriteAssets.TOOL_INSPECT, "TOOL_INSPECT");
        assertEquals("\uE055", HudSpriteAssets.TOOL_EQ_ON, "TOOL_EQ_ON");
        assertEquals("\uE056", HudSpriteAssets.TOOL_EQ_OFF, "TOOL_EQ_OFF");

        Map<String, byte[]> entries = new LinkedHashMap<>();
        HudSpriteAssets.addPackEntries(entries);

        byte[] slotsPng = entries.get("assets/nucleation/textures/font/hud_slots.png");
        byte[] divPng = entries.get("assets/nucleation/textures/font/hud_div.png");
        byte[] toolsPng = entries.get("assets/nucleation/textures/font/hud_tools.png");
        assertPngHeader(slotsPng, "hud_slots.png", 36 * 3, 36);
        assertPngHeader(divPng, "hud_div.png", 8, 36);
        assertPngHeader(toolsPng, "hud_tools.png", 28 * 7, 28);

        String hudJson = new String(entries.get("assets/nucleation/font/hud.json"), StandardCharsets.UTF_8);
        Map<?, ?> root = (Map<?, ?>) NucleationCoreUi.parseJson(hudJson);
        List<?> providers = (List<?>) root.get("providers");
        boolean foundSlots = false;
        boolean foundDiv = false;
        boolean foundTools = false;
        for (Object p : providers) {
            if (!(p instanceof Map<?, ?> map)) {
                continue;
            }
            Object file = map.get("file");
            if ("nucleation:font/hud_slots.png".equals(file)) {
                foundSlots = true;
                assertEquals(18L, map.get("height"), "slots height");
                assertEquals(13L, map.get("ascent"), "slots ascent");
                assertEquals(List.of("\uE040\uE041\uE042"), map.get("chars"), "slots chars");
            } else if ("nucleation:font/hud_div.png".equals(file)) {
                foundDiv = true;
                assertEquals(18L, map.get("height"), "div height");
                assertEquals(13L, map.get("ascent"), "div ascent");
                assertEquals(List.of("\uE043"), map.get("chars"), "div chars");
            } else if ("nucleation:font/hud_tools.png".equals(file)) {
                foundTools = true;
                assertEquals(14L, map.get("height"), "tools height");
                assertEquals(11L, map.get("ascent"), "tools ascent");
                assertEquals(List.of("\uE050\uE051\uE052\uE053\uE054\uE055\uE056"), map.get("chars"), "tools chars");
            }
        }
        assertTrue(foundSlots, "hud.json must register hud_slots.png");
        assertTrue(foundDiv, "hud.json must register hud_div.png");
        assertTrue(foundTools, "hud.json must register hud_tools.png");
        passed++;
    }

    private static void testWandItemAssets() throws IOException {
        Map<String, byte[]> entries = new LinkedHashMap<>();
        WandItemAssets.addPackEntries(entries);
        assertEquals(15, entries.size(), "wand item asset entry count");

        for (NucleationWandState.WandMode mode : NucleationWandState.WandMode.values()) {
            String id = mode.itemModelId();
            byte[] png = entries.get("assets/nucleation/textures/item/" + id + ".png");
            assertPngHeader(png, id + ".png", 16, 16);

            byte[] modelBytes = entries.get("assets/nucleation/models/item/" + id + ".json");
            assertTrue(modelBytes != null && modelBytes.length > 0, id + " model json missing");
            Map<?, ?> model = (Map<?, ?>) NucleationCoreUi.parseJson(new String(modelBytes, StandardCharsets.UTF_8));
            assertEquals("minecraft:item/handheld", model.get("parent"), id + " model parent");
            Map<?, ?> textures = (Map<?, ?>) model.get("textures");
            assertEquals("nucleation:item/" + id, textures.get("layer0"), id + " model layer0");

            byte[] itemDefBytes = entries.get("assets/nucleation/items/" + id + ".json");
            assertTrue(itemDefBytes != null && itemDefBytes.length > 0, id + " item def json missing");
            Map<?, ?> itemDef = (Map<?, ?>) NucleationCoreUi.parseJson(new String(itemDefBytes, StandardCharsets.UTF_8));
            Map<?, ?> defModel = (Map<?, ?>) itemDef.get("model");
            assertEquals("minecraft:model", defModel.get("type"), id + " item def type");
            assertEquals("nucleation:item/" + id, defModel.get("model"), id + " item def model");
        }
        passed++;
    }

    private static void testResolveBlockAtlasSprite() {
        NucleationWandState.BusSettings s = new NucleationWandState.BusSettings();
        assertEquals("minecraft:block/smooth_stone", s.resolveBlockAtlasSprite(), "default smooth_stone");

        s.supportBlock = "wool";
        assertEquals("minecraft:block/cyan_wool", s.resolveBlockAtlasSprite(), "wool preset");
        s.supportBlock = "rainbow";
        assertEquals("minecraft:block/cyan_wool", s.resolveBlockAtlasSprite(), "rainbow preset");
        s.supportBlock = "concrete";
        assertEquals("minecraft:block/light_blue_concrete", s.resolveBlockAtlasSprite(), "concrete preset");
        s.supportBlock = "terracotta";
        assertEquals("minecraft:block/orange_terracotta", s.resolveBlockAtlasSprite(), "terracotta preset");

        s.supportBlock = "minecraft:quartz_block";
        assertEquals("minecraft:block/quartz_block_side", s.resolveBlockAtlasSprite(), "quartz_block");
        s.supportBlock = "smooth_quartz";
        assertEquals("minecraft:block/quartz_block_bottom", s.resolveBlockAtlasSprite(), "smooth_quartz");
        s.supportBlock = "grass_block";
        assertEquals("minecraft:block/grass_block_side", s.resolveBlockAtlasSprite(), "grass_block");
        s.supportBlock = "basalt";
        assertEquals("minecraft:block/basalt_side", s.resolveBlockAtlasSprite(), "basalt");
        s.supportBlock = "polished_basalt";
        assertEquals("minecraft:block/polished_basalt_side", s.resolveBlockAtlasSprite(), "polished_basalt");
        s.supportBlock = "bone_block";
        assertEquals("minecraft:block/bone_block_side", s.resolveBlockAtlasSprite(), "bone_block");
        s.supportBlock = "hay_block";
        assertEquals("minecraft:block/hay_block_side", s.resolveBlockAtlasSprite(), "hay_block");
        s.supportBlock = "crimson_nylium";
        assertEquals("minecraft:block/crimson_nylium_side", s.resolveBlockAtlasSprite(), "crimson_nylium");
        s.supportBlock = "warped_nylium";
        assertEquals("minecraft:block/warped_nylium_side", s.resolveBlockAtlasSprite(), "warped_nylium");
        s.supportBlock = "crafting_table";
        assertEquals("minecraft:block/crafting_table_front", s.resolveBlockAtlasSprite(), "crafting_table");
        s.supportBlock = "furnace";
        assertEquals("minecraft:block/furnace_front", s.resolveBlockAtlasSprite(), "furnace");
        s.supportBlock = "blast_furnace";
        assertEquals("minecraft:block/blast_furnace_front", s.resolveBlockAtlasSprite(), "blast_furnace");
        s.supportBlock = "smoker";
        assertEquals("minecraft:block/smoker_front", s.resolveBlockAtlasSprite(), "smoker");
        s.supportBlock = "barrel";
        assertEquals("minecraft:block/barrel_side", s.resolveBlockAtlasSprite(), "barrel");
        s.supportBlock = "tnt";
        assertEquals("minecraft:block/tnt_side", s.resolveBlockAtlasSprite(), "tnt");
        s.supportBlock = "dried_kelp_block";
        assertEquals("minecraft:block/dried_kelp_side", s.resolveBlockAtlasSprite(), "dried_kelp_block");
        s.supportBlock = "ancient_debris";
        assertEquals("minecraft:block/ancient_debris_side", s.resolveBlockAtlasSprite(), "ancient_debris");
        s.supportBlock = "target";
        assertEquals("minecraft:block/target_side", s.resolveBlockAtlasSprite(), "target");
        s.supportBlock = "oak_wood";
        assertEquals("minecraft:block/oak_log", s.resolveBlockAtlasSprite(), "oak_wood -> oak_log");
        s.supportBlock = "minecraft:oak_log[axis=x]";
        assertEquals("minecraft:block/oak_log", s.resolveBlockAtlasSprite(), "oak_log strips blockstate");
        s.supportBlock = "minecraft:white_concrete";
        assertEquals("minecraft:block/white_concrete", s.resolveBlockAtlasSprite(), "standard block");
        s.supportBlock = "redstone_lamp";
        assertEquals("minecraft:block/redstone_lamp", s.resolveBlockAtlasSprite(), "redstone_lamp");
        s.supportBlock = "   ";
        assertEquals("minecraft:block/smooth_stone", s.resolveBlockAtlasSprite(), "blank defaults to smooth_stone");
        passed++;
    }

    private static void assertPngHeader(byte[] png, String label, int expectedW, int expectedH) {
        assertTrue(png != null && png.length >= 33, label + " too short");
        assertEquals((byte) 0x89, png[0], label + " png sig[0]");
        assertEquals((byte) 'P', png[1], label + " png sig[1]");
        assertEquals((byte) 'N', png[2], label + " png sig[2]");
        assertEquals((byte) 'G', png[3], label + " png sig[3]");
        assertEquals((byte) 0x0D, png[4], label + " png sig[4]");
        assertEquals((byte) 0x0A, png[5], label + " png sig[5]");
        assertEquals((byte) 0x1A, png[6], label + " png sig[6]");
        assertEquals((byte) 0x0A, png[7], label + " png sig[7]");
        assertEquals(expectedW, readIntBE(png, 16), label + " width");
        assertEquals(expectedH, readIntBE(png, 20), label + " height");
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
