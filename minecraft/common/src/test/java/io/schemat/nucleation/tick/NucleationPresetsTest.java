package io.schemat.nucleation.tick;

import java.util.Arrays;
import java.util.List;
import java.util.Map;
import java.util.Set;

/**
 * Pure-Java verification suite for {@link NucleationPresets} and {@link NucleationCoreUi}.
 *
 * <p>Kept zero-dependency to match {@code :common/build.gradle} (which intentionally ships
 * with no external libraries or test frameworks). Run directly via:
 * {@code java -cp common/build/classes/java/main:common/build/classes/java/test io.schemat.nucleation.tick.NucleationPresetsTest}
 */
public final class NucleationPresetsTest {

    private static int passed = 0;

    public static void main(String[] args) {
        testAllPresetsWellFormed();
        testPresetLookup();
        testResolveMaterialJson();
        testParseStackUnits();
        testRegistriesAndCapabilities();
        testAutoStackParsing();
        testAutoBusParsing();
        testDrcParsing();
        testPaletteInspectDiffNormalizeParsing();
        System.out.println("PASS: " + passed + " test group(s) succeeded.");
    }

    private static void testAllPresetsWellFormed() {
        List<NucleationPresets.SdfPreset> presets = NucleationPresets.listSdfPresets();
        assertTrue(presets.size() >= 10, "expected >= 10 presets, got " + presets.size());
        Set<String> required = Set.of(
                "gyroid", "torus", "torus_knot", "terrain", "arch",
                "dome", "island", "cave", "helix", "wave"
        );
        for (String name : required) {
            assertTrue(NucleationPresets.findSdfPreset(name).isPresent(), "missing preset: " + name);
        }
        for (NucleationPresets.SdfPreset p : presets) {
            assertTrue(!p.name().isBlank(), "blank name");
            assertTrue(!p.description().isBlank(), "blank description for " + p.name());
            assertTrue(!p.expr().isBlank(), "blank expr for " + p.name());
            assertTrue(p.defaultRadius() >= 8 && p.defaultRadius() <= 64, "bad radius for " + p.name());
            assertTrue(!p.category().isBlank(), "blank category for " + p.name());
            // Balanced parentheses and braces in every SDF expression
            assertBalanced(p.name(), p.expr());
            // Default material JSON must parse cleanly via NucleationCoreUi's JSON parser
            Object mat = NucleationCoreUi.parseJson(p.defaultMaterialJson());
            assertTrue(mat instanceof Map<?, ?>, "defaultMaterialJson must be JSON object for " + p.name());
        }
        passed++;
    }

    private static void testPresetLookup() {
        assertEquals("torus_knot", NucleationPresets.findSdfPreset("TORUS-KNOT").orElseThrow().name());
        assertEquals("gyroid", NucleationPresets.findSdfPreset(" gyroid ").orElseThrow().name());
        assertTrue(NucleationPresets.findSdfPreset("nonexistent_preset").isEmpty(), "unknown preset should be empty");
        passed++;
    }

    private static void testResolveMaterialJson() {
        assertEquals("minecraft:stone", NucleationPresets.resolveMaterialJson(null));
        assertEquals("minecraft:stone", NucleationPresets.resolveMaterialJson("   "));
        assertEquals("minecraft:quartz_block", NucleationPresets.resolveMaterialJson("quartz_block"));
        assertEquals("minecraft:stone_bricks", NucleationPresets.resolveMaterialJson("minecraft:stone_bricks"));

        // JSON pass-through
        String rawJson = "{\"solid\":\"minecraft:glass\"}";
        assertEquals(rawJson, NucleationPresets.resolveMaterialJson("  " + rawJson + "  "));

        // Comma-separated ramp (no weights)
        String ramp = NucleationPresets.resolveMaterialJson("stone,deepslate,blackstone");
        Object rampObj = NucleationCoreUi.parseJson(ramp);
        assertTrue(rampObj instanceof Map<?, ?>, "ramp should parse as object");
        Map<?, ?> rampInner = (Map<?, ?>) ((Map<?, ?>) rampObj).get("ramp");
        assertEquals("y", rampInner.get("channel"));
        assertEquals(Boolean.TRUE, rampInner.get("dither"));
        assertEquals(List.of("minecraft:stone", "minecraft:deepslate", "minecraft:blackstone"), rampInner.get("blocks"));

        // Namespaced ramp must NOT be mistaken for weights
        String nsRamp = NucleationPresets.resolveMaterialJson("minecraft:stone,minecraft:tuff");
        Map<?, ?> nsMap = (Map<?, ?>) NucleationCoreUi.parseJson(nsRamp);
        assertTrue(nsMap.containsKey("ramp"), "namespaced blocks without numeric tail must produce ramp");

        // Weighted list (with and without minecraft: namespace)
        String weighted = NucleationPresets.resolveMaterialJson("deepslate:3,minecraft:tuff:1.5");
        Map<?, ?> wMap = (Map<?, ?>) NucleationCoreUi.parseJson(weighted);
        List<?> wList = (List<?>) wMap.get("weighted");
        assertEquals(2, wList.size());
        Map<?, ?> e0 = (Map<?, ?>) wList.get(0);
        Map<?, ?> e1 = (Map<?, ?>) wList.get(1);
        assertEquals("minecraft:deepslate", e0.get("block"));
        assertEquals(3L, e0.get("weight"));
        assertEquals("minecraft:tuff", e1.get("block"));
        assertEquals(1.5, e1.get("weight"));

        // Hex color
        assertEquals("{\"color\":\"#26ebff\",\"palette\":\"solid\"}", NucleationPresets.resolveMaterialJson("#26EBFF"));
        assertEquals("{\"color\":\"#00ffff\",\"palette\":\"solid\"}", NucleationPresets.resolveMaterialJson("#0ff"));
        assertEquals("minecraft:stone", NucleationPresets.resolveMaterialJson("#not-a-color"));
        passed++;
    }

    private static void testParseStackUnits() {
        assertArrayEquals(new int[]{16}, NucleationPresets.parseStackUnits("16"));
        assertArrayEquals(new int[]{8, 4}, NucleationPresets.parseStackUnits("8x4"));
        assertArrayEquals(new int[]{8, 4}, NucleationPresets.parseStackUnits(" 8 X 4 "));
        assertArrayEquals(new int[]{8, 4}, NucleationPresets.parseStackUnits("8,4"));
        assertArrayEquals(new int[]{12, 6}, NucleationPresets.parseStackUnits("12×6"));

        assertThrows(() -> NucleationPresets.parseStackUnits(""));
        assertThrows(() -> NucleationPresets.parseStackUnits("0"));
        assertThrows(() -> NucleationPresets.parseStackUnits("-3"));
        assertThrows(() -> NucleationPresets.parseStackUnits("4x0"));
        assertThrows(() -> NucleationPresets.parseStackUnits("2x3x4"));
        assertThrows(() -> NucleationPresets.parseStackUnits("abc"));
        passed++;
    }

    private static void testRegistriesAndCapabilities() {
        assertEquals(
                List.of("solid", "all", "concrete", "wool", "terracotta", "wood", "grayscale", "structural", "decorative"),
                NucleationPresets.listPaletteNames()
        );
        assertEquals(
                List.of("sphere", "ellipsoid", "cylinder", "cone", "torus", "pyramid", "disk", "box", "line", "bezier"),
                NucleationPresets.listShapeNames()
        );
        assertEquals(
                List.of("schem", "litematic", "nbt", "snbt", "mcstructure", "glb", "usdz"),
                NucleationPresets.listExportFormats()
        );

        String capsJson = NucleationPresets.capabilitiesJson(true);
        Map<?, ?> caps = (Map<?, ?>) NucleationCoreUi.parseJson(capsJson);
        assertEquals(Boolean.TRUE, caps.get("available"));
        assertEquals(NucleationPresets.listSdfPresets().size(), ((List<?>) caps.get("presets")).size());
        passed++;
    }

    private static void testAutoStackParsing() {
        // Raw array format emitted by nucleation::autostack::detect_structures_json
        String raw = "[{\"mode\":\"1d\",\"vectors\":[[2,0,0]],\"coverage\":0.92,"
                + "\"region_min\":[0,0,0],\"region_max\":[11,3,3],"
                + "\"cell_min\":[4,0,0],\"cell_max\":[5,3,3],"
                + "\"label\":\"1D run · X · 92% of build\"}]";
        NucleationCoreUi.AutoStackSummary s = NucleationCoreUi.parseAutoStack(raw);
        assertTrue(s.ok(), "autostack should succeed");
        assertEquals(1, s.candidates().size());
        NucleationCoreUi.AutoStackCandidate c = s.candidates().get(0);
        assertEquals("1d", c.mode());
        assertEquals(92.0, c.coveragePct());
        assertArrayEquals(new int[]{6}, c.currentUnits());
        assertTrue(c.suggestedTargets().contains("3"), "should suggest half");
        assertTrue(c.suggestedTargets().contains("12"), "should suggest 2x");
        assertTrue(s.actionBar().contains("92%"), "actionbar missing coverage: " + s.actionBar());
        assertTrue(c.rawJson().contains("\"vectors\""), "rawJson must preserve structure JSON");
        passed++;
    }

    private static void testAutoBusParsing() {
        String json = "{\"bits\":8,\"routedBits\":8,\"failedBits\":0,\"blocksPlaced\":142,"
                + "\"minDelayRt\":6,\"maxDelayRt\":6,\"skewRt\":0,\"equalized\":true,"
                + "\"drcCount\":0,\"elapsedMs\":12,"
                + "\"lanes\":[{\"bit\":0,\"routed\":true,\"delayRt\":6,\"length\":18}]}";
        NucleationCoreUi.AutoBusReport r = NucleationCoreUi.parseAutoBus(json);
        assertTrue(r.ok(), "autobus should succeed");
        assertEquals(8, r.bits());
        assertEquals(142, r.blocksPlaced());
        assertEquals("⚡ Auto-Bus 8b · 142 blks · 6rt (0 skew) · 0 DRC · 12ms", r.actionBar());
        assertTrue(!r.chatLines().isEmpty(), "chat lines expected");
        passed++;
    }

    private static void testDrcParsing() {
        String json = "{\"count\":1,\"elapsedMs\":4,\"violations\":["
                + "{\"kind\":\"repeater_cycle\",\"x\":10,\"y\":64,\"z\":-5,\"detail\":\"Feedback loop\"}]}";
        NucleationCoreUi.DrcReport r = NucleationCoreUi.parseDrc(json);
        assertTrue(!r.clean(), "should not be clean");
        assertEquals(1, r.count());
        assertEquals("/tp @s 10 64 -5", r.issues().get(0).tpCommand());
        assertTrue(r.actionBar().contains("1 issue"), "bad actionBar: " + r.actionBar());

        // Live Rust nativeRunDrc schema (at / block / distance / diodes without explicit detail)
        String rustJson = "{\"count\":3,\"elapsedMs\":0.306675,\"issues\":["
                + "{\"at\":[-3,-60,14],\"block\":\"minecraft:redstone_wire\",\"kind\":\"floating\"},"
                + "{\"at\":[544,108,586],\"distance\":16,\"kind\":\"power_starved\"},"
                + "{\"diodes\":[[0,-59,12],[1,-59,12],[2,-59,12]],\"kind\":\"repeater_cycle\"}]}";
        NucleationCoreUi.DrcReport rr = NucleationCoreUi.parseDrc(rustJson);
        assertEquals(3, rr.issues().size());
        NucleationCoreUi.DrcIssue i0 = rr.issues().get(0);
        assertEquals(-3, i0.x());
        assertEquals(-60, i0.y());
        assertEquals(14, i0.z());
        assertEquals("redstone_wire", i0.detail());
        NucleationCoreUi.DrcIssue i1 = rr.issues().get(1);
        assertEquals(544, i1.x());
        assertEquals(108, i1.y());
        assertEquals(586, i1.z());
        assertEquals("signal distance 16", i1.detail());
        NucleationCoreUi.DrcIssue i2 = rr.issues().get(2);
        assertEquals(0, i2.x());
        assertEquals(-59, i2.y());
        assertEquals(12, i2.z());
        assertEquals("3 diodes in cycle", i2.detail());
        passed++;
    }

    private static void testPaletteInspectDiffNormalizeParsing() {
        NucleationCoreUi.PaletteGradientReport pal = NucleationCoreUi.parsePaletteGradient(
                "{\"palette\":\"solid\",\"from\":\"#000000\",\"to\":\"#ffffff\",\"steps\":2,\"distinct\":true,"
                        + "\"entries\":[{\"block\":\"minecraft:black_concrete\",\"hex\":\"#080a0f\"},"
                        + "{\"block\":\"minecraft:white_concrete\",\"hex\":\"#cfd5d6\"}]}"
        );
        assertTrue(pal.ok(), "palette should succeed");
        assertEquals("/nuc recolor black_concrete,white_concrete", pal.recolorCommand());

        NucleationCoreUi.InspectReport insp = NucleationCoreUi.parseInspect(
                "{\"source\":\"cpu.schem\",\"size\":[16,8,12],\"nonAirBlocks\":512,\"paletteSize\":14,"
                        + "\"tileEntities\":3,\"entities\":1,\"elapsedMs\":2,"
                        + "\"topBlocks\":[{\"block\":\"minecraft:stone\",\"count\":200}]}"
        );
        assertTrue(insp.actionBar().contains("16×8×12"), "bad inspect actionbar: " + insp.actionBar());
        assertEquals("cpu.schem", insp.source());

        NucleationCoreUi.InspectReport inspDefaultOverride = NucleationCoreUi.parseInspect(
                "{\"source\":\"region\",\"size\":[4,4,4],\"nonAirBlocks\":8,\"paletteSize\":2}",
                "alu_v2"
        );
        assertEquals("alu_v2", inspDefaultOverride.source());
        NucleationCoreUi.InspectReport inspMissingOverride = NucleationCoreUi.parseInspect(
                "{\"size\":[4,4,4],\"nonAirBlocks\":8,\"paletteSize\":2}",
                "alu_v3"
        );
        assertEquals("alu_v3", inspMissingOverride.source());
        NucleationCoreUi.InspectReport inspExplicitKept = NucleationCoreUi.parseInspect(
                "{\"source\":\"my.schem\",\"size\":[4,4,4],\"nonAirBlocks\":8,\"paletteSize\":2}",
                "alu_v4"
        );
        assertEquals("my.schem", inspExplicitKept.source());

        NucleationCoreUi.DiffReport diff = NucleationCoreUi.parseDiff(
                "{\"added\":4,\"removed\":2,\"replaced\":1,\"unchanged\":100,\"elapsedMs\":5,"
                        + "\"samples\":[{\"x\":1,\"y\":2,\"z\":3,\"from\":\"minecraft:stone\",\"to\":\"minecraft:glass\"}]}"
        );
        assertEquals(7L, diff.totalChanged());
        assertTrue(diff.actionBar().contains("+4 -2 ~1"), "bad diff actionbar: " + diff.actionBar());

        NucleationCoreUi.NormalizeReport norm = NucleationCoreUi.parseNormalize(
                "{\"target\":\"1.21\",\"changedBlocks\":24,\"totalBlocks\":300,"
                        + "\"paletteBefore\":18,\"paletteAfter\":12,\"elapsedMs\":3}"
        );
        assertTrue(norm.actionBar().contains("12"), "bad normalize actionbar: " + norm.actionBar());
        passed++;
    }

    private static void assertBalanced(String name, String expr) {
        int paren = 0;
        int brace = 0;
        for (int i = 0; i < expr.length(); i++) {
            char c = expr.charAt(i);
            if (c == '(') paren++;
            else if (c == ')') paren--;
            else if (c == '{') brace++;
            else if (c == '}') brace--;
            assertTrue(paren >= 0, "unmatched ')' in preset " + name);
            assertTrue(brace >= 0, "unmatched '}' in preset " + name);
        }
        assertEquals(0, paren, "unclosed '(' in preset " + name);
        assertEquals(0, brace, "unclosed '{' in preset " + name);
    }

    private static void assertTrue(boolean cond, String msg) {
        if (!cond) throw new AssertionError(msg);
    }

    private static void assertEquals(Object expected, Object actual) {
        if (!java.util.Objects.equals(expected, actual)) {
            throw new AssertionError("expected=" + expected + " actual=" + actual);
        }
    }

    private static void assertEquals(Object expected, Object actual, String msg) {
        if (!java.util.Objects.equals(expected, actual)) {
            throw new AssertionError(msg + " (expected=" + expected + " actual=" + actual + ")");
        }
    }

    private static void assertArrayEquals(int[] expected, int[] actual) {
        if (!Arrays.equals(expected, actual)) {
            throw new AssertionError("expected=" + Arrays.toString(expected) + " actual=" + Arrays.toString(actual));
        }
    }

    private static void assertThrows(Runnable action) {
        try {
            action.run();
        } catch (IllegalArgumentException expected) {
            return;
        }
        throw new AssertionError("expected IllegalArgumentException");
    }
}
