package io.schemat.nucleation.tick;

import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.util.Map;

/**
 * Generates the 5 morphing 16x16 pixel-art handheld Omni-Wand textures,
 * item models, and MC 1.21.4+-26.3 item definition JSON entries for the
 * server-pushed resource pack.
 */
public final class WandItemAssets {
    private static final int SIZE = 16;

    private static final String[] WAND_BUS_ART = {
            "................",
            ".........w...w..",
            "........w...b...",
            ".......b...b....",
            "......b...b...w.",
            "......db.b...b..",
            ".......wbw..b...",
            "......Ccsbbdb...",
            ".....sk.Ccsb....",
            "....sk...cd.....",
            "...sk...........",
            "..sk............",
            "..cC............",
            "..ck............",
            "................",
            "................"
    };

    private static final String[] WAND_PATH_ART = {
            "................",
            "...........v....",
            "..........vmv...",
            ".........vmwmv..",
            "........vmw.wmv.",
            ".........v.w.v..",
            "........Ccmwv...",
            ".......kCcvv....",
            "......pksC......",
            ".....pks........",
            "....pks.........",
            "...pks..........",
            "..pks...........",
            "..kp............",
            "................",
            "................"
    };

    private static final String[] WAND_PROBE_ART = {
            "................",
            "..............w.",
            ".............g..",
            "............g...",
            "...........g....",
            "..........C.....",
            "........csgC....",
            ".......cgecs....",
            "......kcsck.....",
            ".....kckc.......",
            "....ksk.........",
            "...ksk..........",
            "..Csk...........",
            "..Cc............",
            "................",
            "................"
    };

    private static final String[] WAND_STACK_ART = {
            "................",
            "........gg......",
            ".......gawg.....",
            "......ga..g.....",
            "......g...wa.g..",
            ".......g....ga..",
            ".......Cc...aag.",
            "......Ccs..g.g..",
            ".....skCc...ag..",
            "....sk...gaag...",
            "...sk.....gg....",
            "..sk............",
            ".sk.............",
            ".ks.............",
            "................",
            "................"
    };

    private static final String[] WAND_INSPECT_ART = {
            "................",
            ".........ssss...",
            "........lwwbbs..",
            ".......lwgddbbs.",
            ".......lgddddbs.",
            ".......lsdddcbs.",
            ".......ksdbbbk..",
            "......kskssss...",
            ".....lsk..kk....",
            "....lsk.........",
            "...lsk..........",
            "..lsk...........",
            ".lsk............",
            ".lk.............",
            "................",
            "................"
    };

    private static final Map<Character, Integer> BUS_PALETTE = Map.of(
            'O', 0xFF0A101D,
            'k', 0xFF1E293B,
            's', 0xFF475569,
            'c', 0xFFB45309,
            'C', 0xFFF59E0B,
            'd', 0xFF0284C7,
            'b', 0xFF26EBFF,
            'w', 0xFFE0FCFF
    );

    private static final Map<Character, Integer> PATH_PALETTE = Map.of(
            'O', 0xFF0D0818,
            'k', 0xFF1E1430,
            'p', 0xFF4C286D,
            's', 0xFF6B3FA0,
            'c', 0xFFB45309,
            'C', 0xFFF59E0B,
            'v', 0xFF9333EA,
            'm', 0xFFE066FF,
            'w', 0xFFFCE7FF
    );

    private static final Map<Character, Integer> PROBE_PALETTE = Map.of(
            'O', 0xFF091412,
            'k', 0xFF1F2937,
            's', 0xFF64748B,
            'c', 0xFFB45309,
            'C', 0xFFFBBF24,
            'e', 0xFF10B981,
            'g', 0xFF38F28C,
            'w', 0xFFDCFFE9
    );

    private static final Map<Character, Integer> STACK_PALETTE = Map.of(
            'O', 0xFF141008,
            'k', 0xFF1E293B,
            's', 0xFF475569,
            'c', 0xFF92400E,
            'C', 0xFFD97706,
            'g', 0xFFF59E0B,
            'a', 0xFFFBBF24,
            'w', 0xFFFFF3C4
    );

    private static final Map<Character, Integer> INSPECT_PALETTE = Map.of(
            'O', 0xFF0B1320,
            'k', 0xFF334155,
            's', 0xFF94A3B8,
            'l', 0xFFE2E8F0,
            'c', 0xFF0E7490,
            'd', 0xFF0C4A6E,
            'b', 0xFF38BDF8,
            'g', 0xFFBAE6FD,
            'w', 0xFFF0F9FF
    );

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
                    renderOutlinedSprite(spec.art(), spec.palette())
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

    private static byte[] renderOutlinedSprite(String[] art, Map<Character, Integer> palette) throws IOException {
        if (art.length != SIZE) {
            throw new IllegalStateException("Expected 16 rows in wand sprite, got " + art.length);
        }
        char[][] grid = new char[SIZE][SIZE];
        for (int y = 0; y < SIZE; y++) {
            String row = art[y];
            if (row.length() != SIZE) {
                throw new IllegalStateException("Expected 16 chars in wand sprite row " + y + ", got " + row.length());
            }
            for (int x = 0; x < SIZE; x++) {
                grid[y][x] = row.charAt(x);
            }
        }

        // Apply crisp 1px 4-neighbor dark pixel-art outline around silhouette
        char[][] out = new char[SIZE][SIZE];
        for (int y = 0; y < SIZE; y++) {
            for (int x = 0; x < SIZE; x++) {
                char c = grid[y][x];
                if (c != '.') {
                    out[y][x] = c;
                } else if (isOpaque(grid, x - 1, y)
                        || isOpaque(grid, x + 1, y)
                        || isOpaque(grid, x, y - 1)
                        || isOpaque(grid, x, y + 1)) {
                    out[y][x] = 'O';
                } else {
                    out[y][x] = '.';
                }
            }
        }

        byte[] rgba = new byte[SIZE * SIZE * 4];
        for (int y = 0; y < SIZE; y++) {
            for (int x = 0; x < SIZE; x++) {
                char c = out[y][x];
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

    private static boolean isOpaque(char[][] grid, int x, int y) {
        return x >= 0 && x < SIZE && y >= 0 && y < SIZE && grid[y][x] != '.' && grid[y][x] != 'O';
    }
}
