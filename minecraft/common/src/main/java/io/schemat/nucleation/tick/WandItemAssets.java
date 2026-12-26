package io.schemat.nucleation.tick;

import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.util.Map;

/**
 * Generates 5 sober, minimalist brushed-titanium 16x16 pixel-art Omni-Wand textures,
 * refined handheld item models, and MC 1.21.4+-26.3 item definition JSON entries for
 * the server-pushed resource pack.
 *
 * <p>All 5 modes share one cohesive precision drafting-stylus silhouette in matte gunmetal
 * and satin silver; only the fine collar LED and precision instrument tip morph per mode.
 */
public final class WandItemAssets {
    private static final int SIZE = 16;

    // 1. Bus: slim titanium stylus with fine precision dual-trace tip & subtle cyan LED collar
    private static final String[] WAND_BUS_ART = {
            "................",
            "...........wb...",
            "..........ba.w..",
            "..........laab..",
            ".........slla...",
            "........sbm.....",
            ".......sado.....",
            "......slmo......",
            ".....sdmo.......",
            "....sdmo........",
            "...sdmo.........",
            "..sdmo..........",
            "..dmo...........",
            "..oo............",
            "................",
            "................"
    };

    // 2. Waypoints (Path): same titanium stylus with a clean, restrained violet diamond nib
    private static final String[] WAND_PATH_ART = {
            "................",
            "............w...",
            "...........wb...",
            "..........wba...",
            "..........baa...",
            ".........sbm....",
            "........sado....",
            ".......slmo.....",
            "......sdmo......",
            ".....sdmo.......",
            "....sdmo........",
            "...sdmo.........",
            "..sdmo..........",
            "..dmo...........",
            "..oo............",
            "................"
    };

    // 3. Probe: same titanium stylus tapering to a razor-fine silver needle + emerald LED dot
    private static final String[] WAND_PROBE_ART = {
            "................",
            "..............w.",
            ".............l..",
            "............l...",
            "...........s....",
            "..........ls....",
            "........sbmo....",
            ".......sado.....",
            "......slmo......",
            ".....sdmo.......",
            "....sdmo........",
            "...sdmo.........",
            "..sdmo..........",
            "..dmo...........",
            "..oo............",
            "................"
    };

    // 4. Stack: same titanium stylus with a subtle minimalist brass/amber caliper bracket
    private static final String[] WAND_STACK_ART = {
            "................",
            "..........wb....",
            ".........ba.b...",
            ".........a..ba..",
            "..........l..a..",
            ".........sbm....",
            "........sado....",
            ".......slmo.....",
            "......sdmo......",
            ".....sdmo.......",
            "....sdmo........",
            "...sdmo.........",
            "..sdmo..........",
            "..dmo...........",
            "..oo............",
            "................"
    };

    // 5. Inspect: same titanium stylus with a thin satin-silver monocle lens (translucent glass)
    private static final String[] WAND_INSPECT_ART = {
            "................",
            "..........lll...",
            ".........lwgbl..",
            ".........lgggs..",
            ".........lsgas..",
            "........sbmos...",
            ".......sado.....",
            "......slmo......",
            ".....sdmo.......",
            "....sdmo........",
            "...sdmo.........",
            "..sdmo..........",
            "..dmo...........",
            "..oo............",
            "................",
            "................"
    };

    private static Map<Character, Integer> stylusPalette(int accentDeep, int accentBright, int glassTint) {
        return Map.of(
                'o', 0xFF10151F, // refined deep slate underside shadow
                'd', 0xFF1E2634, // matte gunmetal grip
                'm', 0xFF334155, // brushed titanium body
                's', 0xFF64748B, // satin steel bevel
                'l', 0xFFCBD5E1, // crisp silver edge
                'w', 0xFFF1F5F9, // tiny specular glint
                'a', accentDeep,
                'b', accentBright,
                'g', glassTint
        );
    }

    private static final Map<Character, Integer> BUS_PALETTE =
            stylusPalette(0xFF0284C7, 0xFF38BDF8, 0x8838BDF8);
    private static final Map<Character, Integer> PATH_PALETTE =
            stylusPalette(0xFF9333EA, 0xFFC084FC, 0x88C084FC);
    private static final Map<Character, Integer> PROBE_PALETTE =
            stylusPalette(0xFF059669, 0xFF34D399, 0x8834D399);
    private static final Map<Character, Integer> STACK_PALETTE =
            stylusPalette(0xFFD97706, 0xFFFBBF24, 0x88FBBF24);
    private static final Map<Character, Integer> INSPECT_PALETTE =
            stylusPalette(0xFF64748B, 0xFFE2E8F0, 0x6694A3B8);

    private record WandSpec(String modelId, String[] art, Map<Character, Integer> palette) {}

    private static final WandSpec[] WANDS = {
            new WandSpec("wand_bus", WAND_BUS_ART, BUS_PALETTE),
            new WandSpec("wand_path", WAND_PATH_ART, PATH_PALETTE),
            new WandSpec("wand_probe", WAND_PROBE_ART, PROBE_PALETTE),
            new WandSpec("wand_stack", WAND_STACK_ART, STACK_PALETTE),
            new WandSpec("wand_inspect", WAND_INSPECT_ART, INSPECT_PALETTE)
    };

    private WandItemAssets() {}

    /**
     * Adds all 15 Omni-Wand pack entries (5x 16x16 PNG textures, 5x handheld
     * item models, and 5x MC 1.21.4+-26.3 item definition JSONs) to {@code files}.
     */
    public static void addPackEntries(Map<String, byte[]> files) throws IOException {
        for (WandSpec spec : WANDS) {
            String id = spec.modelId();
            files.put(
                    "assets/nucleation/textures/item/" + id + ".png",
                    renderCleanSprite(spec.art(), spec.palette())
            );
            files.put(
                    "assets/nucleation/models/item/" + id + ".json",
                    buildItemModelJson(id).getBytes(StandardCharsets.UTF_8)
            );
            files.put(
                    "assets/nucleation/items/" + id + ".json",
                    buildItemDefinitionJson(id).getBytes(StandardCharsets.UTF_8)
            );
        }
    }

    private static String buildItemModelJson(String modelId) {
        return """
                {
                  "parent": "minecraft:item/handheld",
                  "textures": {
                    "layer0": "nucleation:item/%s"
                  },
                  "display": {
                    "firstperson_righthand": {
                      "rotation": [ 0, -90, 22 ],
                      "translation": [ 1.1, 2.4, 0.8 ],
                      "scale": [ 0.56, 0.56, 0.56 ]
                    },
                    "firstperson_lefthand": {
                      "rotation": [ 0, 90, -22 ],
                      "translation": [ 1.1, 2.4, 0.8 ],
                      "scale": [ 0.56, 0.56, 0.56 ]
                    }
                  }
                }
                """.formatted(modelId);
    }

    private static String buildItemDefinitionJson(String modelId) {
        return """
                {
                  "model": {
                    "type": "minecraft:model",
                    "model": "nucleation:item/%s"
                  }
                }
                """.formatted(modelId);
    }

    private static byte[] renderCleanSprite(String[] art, Map<Character, Integer> palette) throws IOException {
        if (art.length != SIZE) {
            throw new IllegalStateException("Expected 16 rows in wand sprite, got " + art.length);
        }
        byte[] rgba = new byte[SIZE * SIZE * 4];
        for (int y = 0; y < SIZE; y++) {
            String row = art[y];
            if (row.length() != SIZE) {
                throw new IllegalStateException("Expected 16 chars in wand sprite row " + y + ", got " + row.length());
            }
            for (int x = 0; x < SIZE; x++) {
                char c = row.charAt(x);
                if (c == '.') {
                    continue;
                }
                Integer argb = palette.get(c);
                if (argb == null) {
                    throw new IllegalStateException("Missing palette color for char '" + c + "'");
                }
                int idx = (y * SIZE + x) * 4;
                rgba[idx] = (byte) ((argb >>> 16) & 0xFF);
                rgba[idx + 1] = (byte) ((argb >>> 8) & 0xFF);
                rgba[idx + 2] = (byte) (argb & 0xFF);
                rgba[idx + 3] = (byte) ((argb >>> 24) & 0xFF);
            }
        }
        return HudSpriteAssets.encodePng(SIZE, SIZE, rgba);
    }
}
