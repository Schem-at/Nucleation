package io.schemat.nucleation.tick;


import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.util.Map;
import java.util.zip.CRC32;
import java.util.zip.Deflater;

/**
 * Procedurally generates 2x HiDPI RGBA sprites and custom bitmap/space font
 * definitions for Nucleation's slim 14px 9-slice glass pill HUD engine.
 *
 * <p>All sprites live inside the server-pushed resource pack (~4 KB total)
 * and work on 100% vanilla and Sodium clients with zero client mod required.
 */
public final class HudSpriteAssets {
    // 9-slice slim 14px pill sprites (28px tall @ 2x HiDPI -> height 14, ascent 10)
    // Cell order in both sheets: [0:L(4px), 1:R(4px), 2:B1, 3:B2, 4:B4, 5:B8, 6:B16, 7:B32, 8:B64]
    public static final char BG_LEFT = '\uE000';
    public static final char BG_RIGHT = '\uE001';
    public static final char BG_BODY_BASE = '\uE002'; // +0..+6 for 1,2,4,8,16,32,64 px
    public static final char RIM_LEFT = '\uE030';
    public static final char RIM_RIGHT = '\uE031';
    public static final char RIM_BODY_BASE = '\uE032'; // +0..+6 for 1,2,4,8,16,32,64 px
    public static final int PILL_CAP_WIDTH = 4;
    public static final int PILL_BODY_BITS = 7; // 1..64 px

    // 11 crisp 2x HiDPI status icons (18x18 each -> height 9, ascent 8, exact advance 9px)
    public static final String ICON_BOLT = "\uE010";
    public static final String ICON_PAUSE = "\uE011";
    public static final String ICON_WARP = "\uE012";
    public static final String ICON_SLOW = "\uE013";
    public static final String ICON_WARN = "\uE014";
    public static final String ICON_REC = "\uE015";
    public static final String ICON_CUBE = "\uE016";
    public static final String ICON_SAVE = "\uE017";
    public static final String ICON_PROBE = "\uE018";
    public static final String ICON_COMPASS = "\uE019";
    public static final String ICON_WAYPOINT = "\uE01A";
    public static final int ICON_ADVANCE = 9;

    // 11 micro-bar levels 0..10 (4x16 @ 2x HiDPI -> height 8, ascent 7, exact advance 3px)
    public static final char BAR_BASE = '\uE020';
    public static final int BAR_LEVELS = 11;
    public static final int BAR_ADVANCE = 3;
    public static final int SCOPE_BAR_COUNT = 8;

    // 2nd-hotbar glass slot dock sprites (36x36 @ 2x HiDPI -> height 18, ascent 13, exact advance 18px)
    public static final String SLOT_IDLE = "\uE040";
    public static final String SLOT_ACTIVE = "\uE041";
    public static final String SLOT_SWATCH = "\uE042";
    public static final int SLOT_ADVANCE = 18;

    // Slim vertical slot divider (8x36 @ 2x HiDPI -> height 18, ascent 13, exact advance 5px)
    public static final String SLOT_DIV = "\uE043";
    public static final int DIV_ADVANCE = 5;

    // Live 8x8 block-atlas sprite advance
    public static final int ATLAS_SPRITE_ADVANCE = 8;

    // 7 bespoke 2x HiDPI tool icons (28x28 @ 2x HiDPI -> height 14, ascent 11, exact advance 14px)
    public static final String TOOL_BUS = "\uE050";
    public static final String TOOL_WP = "\uE051";
    public static final String TOOL_PROBE = "\uE052";
    public static final String TOOL_STACK = "\uE053";
    public static final String TOOL_INSPECT = "\uE054";
    public static final String TOOL_EQ_ON = "\uE055";
    public static final String TOOL_EQ_OFF = "\uE056";
    public static final int TOOL_ADVANCE = 14;

    // Binary negative/positive pixel advance codepoints (space provider)
    private static final char NEG_BASE = '\uE100'; // -1, -2, -4, -8, -16, -32, -64, -128, -256
    private static final char POS_BASE = '\uE110'; // +1, +2, +4, +8, +16, +32, +64, +128, +256
    private static final int SHIFT_BITS = 9;

    private HudSpriteAssets() {}

    /** Returns the custom space-font string advancing the cursor by {@code px} GUI pixels. */
    public static String shift(int px) {
        if (px == 0) {
            return "";
        }
        StringBuilder sb = new StringBuilder(6);
        boolean neg = px < 0;
        int rem = Math.abs(px);
        while (rem > 0) {
            for (int bit = SHIFT_BITS - 1; bit >= 0; bit--) {
                int step = 1 << bit;
                if (rem >= step) {
                    sb.append((char) ((neg ? NEG_BASE : POS_BASE) + bit));
                    rem -= step;
                    break;
                }
            }
        }
        return sb.toString();
    }

    /**
     * Composes a seamless 9-slice pill glyph sequence of exact {@code totalWidthPx} GUI pixels
     * (minimum {@code 8px}), using {@code -1px} kerning after each slice so zero gaps or seams appear.
     */
    public static String composePillSlices(int totalWidthPx, boolean rim) {
        int w = Math.max(PILL_CAP_WIDTH * 2, totalWidthPx);
        int inner = w - PILL_CAP_WIDTH * 2;
        char left = rim ? RIM_LEFT : BG_LEFT;
        char right = rim ? RIM_RIGHT : BG_RIGHT;
        char bodyBase = rim ? RIM_BODY_BASE : BG_BODY_BASE;
        String neg1 = shift(-1);

        StringBuilder sb = new StringBuilder(24);
        sb.append(left).append(neg1);
        int rem = inner;
        while (rem > 0) {
            for (int bit = PILL_BODY_BITS - 1; bit >= 0; bit--) {
                int step = 1 << bit;
                if (rem >= step) {
                    sb.append((char) (bodyBase + bit)).append(neg1);
                    rem -= step;
                    break;
                }
            }
        }
        sb.append(right).append(neg1);
        return sb.toString();
    }

    /** Returns the micro-bar glyph for level {@code 0..10}. */
    public static String barGlyph(int level) {
        int clamped = Math.max(0, Math.min(BAR_LEVELS - 1, level));
        return String.valueOf((char) (BAR_BASE + clamped));
    }

    /** Exact pixel width of ASCII text rendered in Minecraft's default font. */
    public static int measureText(String s, boolean bold) {
        int w = 0;
        for (int i = 0; i < s.length(); i++) {
            w += charWidth(s.charAt(i), bold);
        }
        return w;
    }

    /** Truncates {@code s} with {@code …} so its measured pixel width does not exceed {@code maxPx}. */
    public static String truncateToPx(String s, int maxPx, boolean bold) {
        if (measureText(s, bold) <= maxPx) {
            return s;
        }
        int ellipsisW = charWidth('…', bold);
        int budget = Math.max(0, maxPx - ellipsisW);
        int w = 0;
        int end = 0;
        for (int i = 0; i < s.length(); i++) {
            int cw = charWidth(s.charAt(i), bold);
            if (w + cw > budget) {
                break;
            }
            w += cw;
            end = i + 1;
        }
        return s.substring(0, end) + "…";
    }

    private static int charWidth(char c, boolean bold) {
        int base = switch (c) {
            case ' ' -> 4;
            case '!', ',', '.', ':', ';', 'i', '|', '·' -> 2;
            case '\'', '`', 'l' -> 3;
            case 'I', 't', '[', ']', '"' -> 4;
            case 'f', 'k', '<', '>', '(', ')', '{', '}' -> 5;
            case '@', '~', '…' -> 7;
            default -> 6;
        };
        return (bold && c != ' ') ? base + 1 : base;
    }

    /** Adds `assets/nucleation/font/hud.json` and all 2x HiDPI HUD sprite PNGs into the pack ZIP map. */
    public static void addPackEntries(Map<String, byte[]> files) throws IOException {
        files.put("assets/nucleation/font/hud.json", buildHudFontJson().getBytes(StandardCharsets.UTF_8));
        files.put("assets/nucleation/textures/font/hud_pill_bg.png", buildPillSheetPng(false));
        files.put("assets/nucleation/textures/font/hud_pill_rim.png", buildPillSheetPng(true));
        files.put("assets/nucleation/textures/font/hud_icons.png", buildIconsPng());
        files.put("assets/nucleation/textures/font/hud_bars.png", buildBarsPng());
        files.put("assets/nucleation/textures/font/hud_slots.png", buildSlotsPng());
        files.put("assets/nucleation/textures/font/hud_div.png", buildDivPng());
        files.put("assets/nucleation/textures/font/hud_tools.png", buildToolsPng());
    }

    private static String buildHudFontJson() {
        StringBuilder sb = new StringBuilder(1400);
        sb.append("{\n  \"providers\": [\n");

        // 1. Binary space advances
        sb.append("    {\n      \"type\": \"space\",\n      \"advances\": {\n");
        for (int bit = 0; bit < SHIFT_BITS; bit++) {
            int step = 1 << bit;
            sb.append(String.format("        \"\\u%04x\": %d,\n", (int) (NEG_BASE + bit), -step));
        }
        for (int bit = 0; bit < SHIFT_BITS; bit++) {
            int step = 1 << bit;
            String comma = (bit == SHIFT_BITS - 1) ? "" : ",";
            sb.append(String.format("        \"\\u%04x\": %d%s\n", (int) (POS_BASE + bit), step, comma));
        }
        sb.append("      }\n    },\n");

        // 2. Slim 14px 9-slice glass pill backdrop + tintable rim
        sb.append("""
                    {
                      "type": "bitmap",
                      "file": "nucleation:font/hud_pill_bg.png",
                      "height": 14,
                      "ascent": 10,
                      "chars": ["\\ue000\\ue001\\ue002\\ue003\\ue004\\ue005\\ue006\\ue007\\ue008"]
                    },
                    {
                      "type": "bitmap",
                      "file": "nucleation:font/hud_pill_rim.png",
                      "height": 14,
                      "ascent": 10,
                      "chars": ["\\ue030\\ue031\\ue032\\ue033\\ue034\\ue035\\ue036\\ue037\\ue038"]
                    },
                    {
                      "type": "bitmap",
                      "file": "nucleation:font/hud_icons.png",
                      "height": 9,
                      "ascent": 8,
                      "chars": ["\\ue010\\ue011\\ue012\\ue013\\ue014\\ue015\\ue016\\ue017\\ue018\\ue019\\ue01a"]
                    },
                    {
                      "type": "bitmap",
                      "file": "nucleation:font/hud_bars.png",
                      "height": 8,
                      "ascent": 7,
                      "chars": ["\\ue020\\ue021\\ue022\\ue023\\ue024\\ue025\\ue026\\ue027\\ue028\\ue029\\ue02a"]
                    },
                    {
                      "type": "bitmap",
                      "file": "nucleation:font/hud_slots.png",
                      "height": 18,
                      "ascent": 13,
                      "chars": ["\\ue040\\ue041\\ue042"]
                    },
                    {
                      "type": "bitmap",
                      "file": "nucleation:font/hud_div.png",
                      "height": 18,
                      "ascent": 13,
                      "chars": ["\\ue043"]
                    },
                    {
                      "type": "bitmap",
                      "file": "nucleation:font/hud_tools.png",
                      "height": 14,
                      "ascent": 11,
                      "chars": ["\\ue050\\ue051\\ue052\\ue053\\ue054\\ue055\\ue056"]
                    }
                  ]
                }
                """);
        return sb.toString();
    }

    // -------------------------------------------------------------------------
    // Procedural 2x HiDPI 9-Slice Pill Sheet (zero seams, zero overlap!)
    // -------------------------------------------------------------------------

    /**
     * Generates a 9-cell sprite sheet (each cell 128x28 @ 2x HiDPI, height 14 -> scale 0.5).
     * Minecraft trims trailing transparent columns per cell via {@code getActualGlyphWidth},
     * yielding exact advances: L=5 (4+1), R=5 (4+1), B1..B64 = 2,3,5,9,17,33,65.
     */
    private static byte[] buildPillSheetPng(boolean rim) throws IOException {
        final int cellW = 128;
        final int cellH = 28;
        final int cells = 9;
        final int w = cellW * cells;
        final int h = cellH;
        final float radius = 6.0f;
        // Reference full capsule width 48px (2x HiDPI) so left cap=0..7, body=24, right cap=40..47
        final int refW = 48;
        byte[] rgba = new byte[w * h * 4];

        // Cell 0: Left cap (x = 0..7 in ref capsule)
        for (int y = 0; y < cellH; y++) {
            for (int x = 0; x < 8; x++) {
                drawCapsulePixel(rgba, w, x, y, x, y, refW, cellH, radius, rim, true);
            }
        }
        // Cell 1: Right cap (x = refW-8..refW-1 in ref capsule)
        for (int y = 0; y < cellH; y++) {
            for (int x = 0; x < 8; x++) {
                drawCapsulePixel(rgba, w, cellW + x, y, refW - 8 + x, y, refW, cellH, radius, rim, false);
            }
        }
        // Cells 2..8: Body slices of exact HiDPI width 2, 4, 8, 16, 32, 64, 128 (GUI width 1..64)
        for (int bit = 0; bit < PILL_BODY_BITS; bit++) {
            int sliceW = 2 << bit;
            int ox = (2 + bit) * cellW;
            for (int y = 0; y < cellH; y++) {
                for (int x = 0; x < sliceW; x++) {
                    drawCapsulePixel(rgba, w, ox + x, y, refW / 2, y, refW, cellH, radius, rim, false);
                }
            }
        }
        return encodePng(w, h, rgba);
    }

    private static void drawCapsulePixel(
            byte[] rgba, int stride, int dstX, int dstY,
            int refX, int refY, int refW, int refH, float radius,
            boolean rim, boolean isLeftCap
    ) {
        float d = roundedRectSdf(refX + 0.5f, refY + 0.5f, refW, refH, radius);
        if (d > 0.5f) {
            return;
        }
        float cov = clamp01(0.5f - d);
        if (!rim) {
            float yf = refY / (float) (refH - 1);
            float r = lerp(11.0f, 6.0f, yf);
            float g = lerp(16.0f, 9.0f, yf);
            float b = lerp(28.0f, 17.0f, yf);
            float a = 208.0f * cov;
            // Subtle top specular sheen
            if (refY >= 2 && refY <= 4 && d <= -1.2f) {
                float sheen = (refY <= 3 ? 24.0f : 10.0f);
                r += sheen;
                g += sheen * 1.1f;
                b += sheen * 1.35f;
            }
            setPixel(rgba, stride, dstX, dstY, clampByte(r), clampByte(g), clampByte(b), clampByte(a));
        } else {
            float alpha = 0.0f;
            // Crisp 1.5px HiDPI outer neon rim
            if (d >= -1.8f) {
                float edge = clamp01((d + 1.8f) / 1.5f);
                alpha = Math.max(alpha, 190.0f * edge * cov);
            } else if (d >= -4.8f) {
                // Subtle inner bloom halo
                float bloom = clamp01(1.0f - (-d - 1.8f) / 3.0f);
                alpha = Math.max(alpha, 30.0f * bloom * bloom * cov);
            }
            if (alpha >= 1.0f) {
                setPixel(rgba, stride, dstX, dstY, 255, 255, 255, clampByte(alpha));
            }
        }
    }

    // -------------------------------------------------------------------------
    // 11 Crisp 18x18 2x HiDPI Status Icons (height 9 -> exact advance 9px)
    // -------------------------------------------------------------------------

    private static byte[] buildIconsPng() throws IOException {
        final int cell = 18;
        final int count = 11;
        final int w = cell * count;
        final int h = cell;
        byte[] rgba = new byte[w * h * 4];

        // 0: Lightning Bolt (\uE010)
        drawPolygon(rgba, w, 0, cell, new int[][]{
                {10, 1}, {3, 10}, {8, 10}, {6, 17}, {14, 8}, {9, 8}
        }, 255, 255, 255, 255);

        // 1: Pause Bars (\uE011)
        drawRoundedBox(rgba, w, cell + 3, 2, 4, 14, 1.3f, 255, 255, 255, 255);
        drawRoundedBox(rgba, w, cell + 10, 2, 4, 14, 1.3f, 255, 255, 255, 255);

        // 2: Warp Fast-Forward Chevrons (\uE012)
        drawPolygon(rgba, w, cell * 2, cell, new int[][]{{2, 3}, {9, 9}, {2, 15}}, 255, 255, 255, 255);
        drawPolygon(rgba, w, cell * 2, cell, new int[][]{{9, 3}, {16, 9}, {9, 15}}, 255, 255, 255, 255);

        // 3: Slow-Mo Clock Dial (\uE013)
        int ox3 = cell * 3;
        for (int y = 0; y < cell; y++) {
            for (int x = 0; x < cell; x++) {
                float r = (float) Math.hypot((x + 0.5f) - 8.5f, (y + 0.5f) - 9.0f);
                float alpha = clamp01(1.3f - Math.abs(r - 6.2f)) * 245.0f;
                if (x >= 8 && x <= 9 && y >= 4 && y <= 9) alpha = 255.0f;
                if (y >= 8 && y <= 9 && x >= 8 && x <= 12) alpha = 255.0f;
                if (alpha >= 2.0f) setPixel(rgba, w, ox3 + x, y, 255, 255, 255, clampByte(alpha));
            }
        }

        // 4: Warning Triangle (\uE014)
        int ox4 = cell * 4;
        drawPolygon(rgba, w, ox4, cell, new int[][]{{8, 1}, {1, 16}, {16, 16}}, 255, 255, 255, 255);
        for (int y = 6; y <= 11; y++) {
            setPixel(rgba, w, ox4 + 8, y, 16, 18, 24, 240);
            setPixel(rgba, w, ox4 + 9, y, 16, 18, 24, 240);
        }
        for (int y = 13; y <= 14; y++) {
            setPixel(rgba, w, ox4 + 8, y, 16, 18, 24, 240);
            setPixel(rgba, w, ox4 + 9, y, 16, 18, 24, 240);
        }

        // 5: Pulsing Record LED (\uE015)
        int ox5 = cell * 5;
        for (int y = 0; y < cell; y++) {
            for (int x = 0; x < cell; x++) {
                float r = (float) Math.hypot((x + 0.5f) - 8.5f, (y + 0.5f) - 9.0f);
                if (r <= 4.0f) {
                    setPixel(rgba, w, ox5 + x, y, 255, 255, 255, 255);
                } else if (r <= 7.4f) {
                    float g = clamp01(1.0f - (r - 4.0f) / 3.4f);
                    setPixel(rgba, w, ox5 + x, y, 255, 255, 255, clampByte(g * g * 135.0f));
                }
            }
        }

        // 6: Placement Wireframe Cube (\uE016)
        int ox6 = cell * 6;
        drawRoundedBox(rgba, w, ox6 + 2, 2, 13, 14, 1.5f, 255, 255, 255, 240);
        for (int y = 5; y <= 12; y++) {
            for (int x = 5; x <= 11; x++) {
                setPixel(rgba, w, ox6 + x, y, 255, 255, 255, 55);
            }
        }
        drawRoundedBox(rgba, w, ox6 + 7, 7, 3, 4, 0.8f, 255, 255, 255, 255);

        // 7: Save / Checkpoint Diamond (\uE017)
        drawPolygon(rgba, w, cell * 7, cell, new int[][]{
                {8, 1}, {15, 9}, {8, 16}, {1, 9}
        }, 255, 255, 255, 245);
        drawRoundedBox(rgba, w, cell * 7 + 6, 7, 5, 4, 1.0f, 16, 22, 32, 220);

        // 8: Probe Pin / Multimeter (\uE018)
        int ox8 = cell * 8;
        for (int y = 0; y < cell; y++) {
            for (int x = 0; x < cell; x++) {
                float r = (float) Math.hypot((x + 0.5f) - 8.5f, (y + 0.5f) - 6.5f);
                if (r <= 4.5f) {
                    setPixel(rgba, w, ox8 + x, y, 255, 255, 255, 255);
                }
            }
        }
        drawRoundedBox(rgba, w, ox8 + 7, 10, 3, 7, 0.8f, 255, 255, 255, 235);

        // 9: Compass / Rotate Arrow (\uE019)
        int ox9 = cell * 9;
        for (int y = 0; y < cell; y++) {
            for (int x = 0; x < cell; x++) {
                float dx = (x + 0.5f) - 8.5f;
                float dy = (y + 0.5f) - 9.0f;
                float r = (float) Math.hypot(dx, dy);
                double ang = Math.atan2(dy, dx);
                // Open 270-degree arc
                if (ang > -2.6 && ang < 2.2) {
                    float ring = clamp01(1.35f - Math.abs(r - 5.6f));
                    if (ring > 0.02f) {
                        setPixel(rgba, w, ox9 + x, y, 255, 255, 255, clampByte(ring * 245.0f));
                    }
                }
            }
        }
        drawPolygon(rgba, w, ox9, cell, new int[][]{{12, 2}, {16, 7}, {10, 7}}, 255, 255, 255, 255);

        // 10: Waypoint Target Diamond with Center Dot (\uE01A)
        int ox10 = cell * 10;
        for (int y = 0; y < cell; y++) {
            for (int x = 0; x < cell; x++) {
                float dx = Math.abs((x + 0.5f) - 8.5f);
                float dy = Math.abs((y + 0.5f) - 9.0f);
                float manhattan = dx + dy;
                float ring = clamp01(1.3f - Math.abs(manhattan - 6.2f)) * 245.0f;
                float r = (float) Math.hypot(dx, dy);
                float dot = clamp01(2.2f - r) * 255.0f;
                float alpha = Math.max(ring, dot);
                if (alpha >= 2.0f) {
                    setPixel(rgba, w, ox10 + x, y, 255, 255, 255, clampByte(alpha));
                }
            }
        }

        // Anchor column x=15 in every cell (actualGlyphWidth=16, scale=0.5 -> exact advance = 9px!)
        for (int i = 0; i < count; i++) {
            int ax = i * cell + 15;
            int idx = ((cell - 1) * w + ax) * 4;
            if ((rgba[idx + 3] & 0xFF) == 0) {
                setPixel(rgba, w, ax, cell - 1, 255, 255, 255, 1);
            }
            // Clear cols 16..17 so no icon exceeds 16px width
            for (int y = 0; y < cell; y++) {
                setPixel(rgba, w, i * cell + 16, y, 0, 0, 0, 0);
                setPixel(rgba, w, i * cell + 17, y, 0, 0, 0, 0);
            }
        }
        return encodePng(w, h, rgba);
    }

    // -------------------------------------------------------------------------
    // 11 Crisp 4x16 2x HiDPI Micro-Bars (height 8 -> exact advance 3px)
    // -------------------------------------------------------------------------

    private static byte[] buildBarsPng() throws IOException {
        final int cellW = 4;
        final int cellH = 16;
        final int w = cellW * BAR_LEVELS;
        final int h = cellH;
        byte[] rgba = new byte[w * h * 4];

        for (int lvl = 0; lvl < BAR_LEVELS; lvl++) {
            int ox = lvl * cellW;
            int barH = (lvl == 0) ? 2 : Math.min(14, 2 + lvl * 12 / 10);
            int topY = 15 - barH;
            int botY = 15;
            for (int y = topY; y < botY; y++) {
                float t = (botY - topY <= 1) ? 0.0f : (y - topY) / (float) (botY - topY - 1);
                int alpha;
                if (lvl == 0) {
                    alpha = 70;
                } else if (y < topY + 2) {
                    alpha = 255;
                } else {
                    alpha = clampByte(lerp(225.0f, 120.0f, t));
                }
                for (int x = 0; x < cellW; x++) {
                    setPixel(rgba, w, ox + x, y, 255, 255, 255, alpha);
                }
            }
        }
        return encodePng(w, h, rgba);
    }

    // -------------------------------------------------------------------------
    // 2nd-Hotbar Glass Slot Dock (3x 36x36 @ 2x HiDPI -> exact advance 18px)
    // -------------------------------------------------------------------------

    /**
     * Generates 3 glass dock slot cells (36x36 each, height 18, scale 0.5).
     * Anchored at col x=33 with cols 34..35 transparent so Minecraft's bitmap
     * advance formula {@code (int)(0.5 + actualWidth * 0.5) + 1} yields exact
     * {@link #SLOT_ADVANCE} (18 GUI px) for every glyph.
     */
    private static byte[] buildSlotsPng() throws IOException {
        final int cellW = 36;
        final int cellH = 36;
        final int cells = 3;
        final int w = cellW * cells;
        final int h = cellH;
        final int slotW = 34; // x = 0..33
        final int slotY = 1;  // y = 1..34 (crisp 17x17 GUI px keycap + 1px spacing)
        final int slotH = 34;
        final float radius = 6.0f;
        byte[] rgba = new byte[w * h * 4];

        // Cell 0: SLOT_IDLE (\uE040) - translucent dark glass rounded slot
        drawGlassSlotBase(rgba, w, 0, slotY, slotW, slotH, radius);

        // Cell 1: SLOT_ACTIVE (\uE041) - white tintable glowing rim (transparent interior)
        int ox1 = cellW;
        for (int y = 0; y < slotH; y++) {
            for (int x = 0; x < slotW; x++) {
                float d = roundedRectSdf(x + 0.5f, y + 0.5f, slotW, slotH, radius);
                if (d > 0.5f) {
                    continue;
                }
                float cov = clamp01(0.5f - d);
                float alpha = 0.0f;
                // Crisp 1 GUI px (2 HiDPI px) rounded white rim (d in [-2.1, 0.5])
                if (d >= -2.1f) {
                    alpha = Math.max(alpha, 238.0f * cov);
                } else if (d >= -6.4f) {
                    // Soft inner glow halo so tinting radiates inward over the dark glass
                    float bloom = clamp01(1.0f - (-d - 2.1f) / 4.3f);
                    alpha = Math.max(alpha, 56.0f * bloom * bloom * cov);
                }
                // Bright top accent bar centered along top edge
                if (y >= 0 && y <= 2 && x >= 9 && x <= 24) {
                    alpha = Math.max(alpha, 255.0f * cov);
                } else if (y == 3 && x >= 11 && x <= 22) {
                    alpha = Math.max(alpha, 130.0f * cov);
                }
                // Refined 1 HiDPI px corner L-ticks tucked cleanly inside the rim
                boolean tickTop = y == 4 && ((x >= 4 && x <= 7) || (x >= slotW - 8 && x <= slotW - 5));
                boolean tickBot = y == slotH - 5 && ((x >= 4 && x <= 7) || (x >= slotW - 8 && x <= slotW - 5));
                boolean tickLeft = x == 4 && ((y >= 4 && y <= 7) || (y >= slotH - 8 && y <= slotH - 5));
                boolean tickRight = x == slotW - 5 && ((y >= 4 && y <= 7) || (y >= slotH - 8 && y <= slotH - 5));
                if (tickTop || tickBot || tickLeft || tickRight) {
                    alpha = Math.max(alpha, 195.0f * cov);
                }
                if (alpha >= 1.0f) {
                    setPixel(rgba, w, ox1 + x, slotY + y, 255, 255, 255, clampByte(alpha));
                }
            }
        }

        // Cell 2: SLOT_SWATCH (\uE042) - dark glass slot + machined 10x10 bezel framing exact 8x8 window
        // Centered 8x8 window at GUI x=[5..12], y=[5..12] => HiDPI x=[10..25], y=[10..25]
        // 1px machined border (#475569) at HiDPI x=[8..27], y=[8..27]
        int ox2 = cellW * 2;
        drawGlassSlotBase(rgba, w, ox2, slotY, slotW, slotH, radius);
        for (int y = 8; y <= 27; y++) {
            for (int x = 8; x <= 27; x++) {
                boolean insideWindow = (x >= 10 && x <= 25 && y >= 10 && y <= 25);
                if (insideWindow) {
                    setPixel(rgba, w, ox2 + x, y, 5, 8, 15, 235);
                } else {
                    boolean innerEdge = (x == 9 || x == 26 || y == 9 || y == 26);
                    boolean topLeft = (x <= 9 || y <= 9) && !(x >= 26 && y <= 9) && !(y >= 26 && x <= 9);
                    if (innerEdge && topLeft) {
                        setPixel(rgba, w, ox2 + x, y, 92, 110, 134, 255); // subtle inner highlight
                    } else if (innerEdge) {
                        setPixel(rgba, w, ox2 + x, y, 64, 79, 99, 255);   // subtle bottom-right bevel
                    } else {
                        setPixel(rgba, w, ox2 + x, y, 71, 85, 105, 255);  // #475569 machined outer rim
                    }
                }
            }
        }

        // Anchor col x=33 (actualGlyphWidth=34, scale=0.5 -> (int)(0.5 + 17) + 1 = 18 exact!)
        for (int i = 0; i < cells; i++) {
            int ax = i * cellW + 33;
            int idx = ((cellH - 1) * w + ax) * 4;
            if ((rgba[idx + 3] & 0xFF) == 0) {
                setPixel(rgba, w, ax, cellH - 1, 255, 255, 255, 1);
            }
            for (int y = 0; y < cellH; y++) {
                setPixel(rgba, w, i * cellW + 34, y, 0, 0, 0, 0);
                setPixel(rgba, w, i * cellW + 35, y, 0, 0, 0, 0);
            }
        }
        return encodePng(w, h, rgba);
    }

    private static void drawGlassSlotBase(byte[] rgba, int stride, int ox, int oy, int sw, int sh, float radius) {
        for (int y = 0; y < sh; y++) {
            float yf = y / (float) (sh - 1);
            for (int x = 0; x < sw; x++) {
                float d = roundedRectSdf(x + 0.5f, y + 0.5f, sw, sh, radius);
                if (d > 0.5f) {
                    continue;
                }
                float cov = clamp01(0.5f - d);
                if (d >= -2.0f) {
                    // Subtle 1 GUI px #2A3B52 border (with slight top highlight)
                    float r = lerp(52.0f, 36.0f, yf);
                    float g = lerp(72.0f, 52.0f, yf);
                    float b = lerp(98.0f, 74.0f, yf);
                    setPixel(rgba, stride, ox + x, oy + y, clampByte(r), clampByte(g), clampByte(b), clampByte(238.0f * cov));
                } else {
                    // Translucent dark glass interior (#0A101B @ ~84% alpha)
                    float r = lerp(14.0f, 8.0f, yf);
                    float g = lerp(21.0f, 12.0f, yf);
                    float b = lerp(36.0f, 22.0f, yf);
                    // Subtle inner top bevel sheen
                    if (y >= 2 && y <= 5 && d <= -2.0f) {
                        float sheen = (y <= 3 ? 22.0f : 9.0f);
                        r += sheen;
                        g += sheen * 1.15f;
                        b += sheen * 1.4f;
                    }
                    setPixel(rgba, stride, ox + x, oy + y, clampByte(r), clampByte(g), clampByte(b), clampByte(214.0f * cov));
                }
            }
        }
    }

    // -------------------------------------------------------------------------
    // Slim Vertical Slot Divider (8x36 @ 2x HiDPI -> exact advance 5px)
    // -------------------------------------------------------------------------

    private static byte[] buildDivPng() throws IOException {
        final int w = 8;
        final int h = 36;
        byte[] rgba = new byte[w * h * 4];
        for (int y = 6; y <= 29; y++) {
            float distFromCenter = Math.abs(y - 17.5f) / 11.5f;
            float fade = clamp01(1.0f - distFromCenter * distFromCenter);
            int alpha = clampByte(180.0f * fade);
            if (alpha > 0) {
                // Crisp 1 GUI px hairline centered at x=3..4
                setPixel(rgba, w, 3, y, 100, 116, 139, alpha);
                setPixel(rgba, w, 4, y, 71, 85, 105, alpha);
            }
        }
        // Anchor col x=7 (actualGlyphWidth=8, scale=0.5 -> (int)(0.5 + 4) + 1 = 5 exact!)
        setPixel(rgba, w, 7, h - 1, 255, 255, 255, 1);
        return encodePng(w, h, rgba);
    }

    // -------------------------------------------------------------------------
    // 7 Bespoke 2x HiDPI Tool Icons (28x28 each, height 14 -> exact advance 14px)
    // -------------------------------------------------------------------------

    private static byte[] buildToolsPng() throws IOException {
        final int cell = 28;
        final int count = 7;
        final int w = cell * count;
        final int h = cell;
        byte[] rgba = new byte[w * h * 4];

        // 0: TOOL_BUS (\uE050) - 3 parallel redstone traces in cyan/white + pin nodes + vertical bus bar
        int ox0 = 0;
        drawRoundedBox(rgba, w, ox0 + 4, 5, 3, 18, 1.0f, 38, 235, 255, 255); // vertical bus bar
        int[] traceYs = {7, 13, 19};
        int[] traceEnds = {18, 21, 16};
        for (int i = 0; i < traceYs.length; i++) {
            int ty = traceYs[i];
            int ex = traceEnds[i];
            drawRoundedBox(rgba, w, ox0 + 6, ty, ex - 6, 2, 0.5f, 38, 235, 255, 240);
            drawRoundedBox(rgba, w, ox0 + 6, ty, Math.min(8, ex - 6), 1, 0.3f, 230, 251, 255, 255);
            // Glowing pin node ring + white core
            drawCircle(rgba, w, ox0, cell, ex + 1.5f, ty + 1.0f, 3.8f, 38, 235, 255, 95);
            drawCircle(rgba, w, ox0, cell, ex + 1.5f, ty + 1.0f, 2.3f, 38, 235, 255, 255);
            drawCircle(rgba, w, ox0, cell, ex + 1.5f, ty + 1.0f, 1.1f, 235, 253, 255, 255);
        }

        // 1: TOOL_WP (\uE051) - violet/magenta hollow diamond waypoint beacon + bright core + cardinal ticks
        int ox1 = cell;
        float cx1 = 13.0f;
        float cy1 = 14.0f;
        for (int y = 0; y < cell; y++) {
            for (int x = 0; x < 26; x++) {
                float dx = Math.abs((x + 0.5f) - cx1);
                float dy = Math.abs((y + 0.5f) - cy1);
                float man = dx + dy;
                if (man <= 9.2f && man >= 5.2f) {
                    float edge = clamp01(1.4f - Math.abs(man - 7.3f));
                    if (edge > 0.02f) {
                        blendPixel(rgba, w, ox1 + x, y, 224, 102, 255, clampByte(250.0f * edge));
                    }
                }
                float core = clamp01(3.4f - man);
                if (core > 0.02f) {
                    int cr = clampByte(lerp(224.0f, 252.0f, core));
                    int cg = clampByte(lerp(102.0f, 232.0f, core));
                    blendPixel(rgba, w, ox1 + x, y, cr, cg, 255, clampByte(255.0f * clamp01(core * 1.4f)));
                }
            }
        }
        // Cardinal ticks (N/S/E/W)
        drawRoundedBox(rgba, w, ox1 + 12, 2, 2, 4, 0.4f, 245, 194, 255, 255);
        drawRoundedBox(rgba, w, ox1 + 12, 22, 2, 4, 0.4f, 245, 194, 255, 255);
        drawRoundedBox(rgba, w, ox1 + 1, 13, 4, 2, 0.4f, 245, 194, 255, 255);
        drawRoundedBox(rgba, w, ox1 + 21, 13, 4, 2, 0.4f, 245, 194, 255, 255);

        // 2: TOOL_PROBE (\uE052) - angled emerald logic-probe needle + glowing tip + waveform pulse
        int ox2 = cell * 2;
        drawSegment(rgba, w, ox2, cell, 4.0f, 22.0f, 11.5f, 12.5f, 2.2f, 52, 211, 153, 255); // handle body
        drawSegment(rgba, w, ox2, cell, 6.5f, 18.8f, 9.5f, 15.0f, 2.4f, 209, 250, 229, 245); // grip collar
        drawSegment(rgba, w, ox2, cell, 11.5f, 12.5f, 17.5f, 5.0f, 1.0f, 215, 255, 232, 255); // fine needle
        drawCircle(rgba, w, ox2, cell, 17.5f, 5.0f, 4.4f, 56, 242, 140, 105); // tip halo
        drawCircle(rgba, w, ox2, cell, 17.5f, 5.0f, 2.1f, 220, 255, 238, 255); // glowing tip
        // Tiny oscilloscope square-wave pulse at bottom-right
        drawSegment(rgba, w, ox2, cell, 11.5f, 21.5f, 14.5f, 21.5f, 0.85f, 56, 242, 140, 250);
        drawSegment(rgba, w, ox2, cell, 14.5f, 21.5f, 14.5f, 16.5f, 0.85f, 56, 242, 140, 250);
        drawSegment(rgba, w, ox2, cell, 14.5f, 16.5f, 18.5f, 16.5f, 0.85f, 190, 255, 220, 255);
        drawSegment(rgba, w, ox2, cell, 18.5f, 16.5f, 18.5f, 21.5f, 0.85f, 56, 242, 140, 250);
        drawSegment(rgba, w, ox2, cell, 18.5f, 21.5f, 23.0f, 21.5f, 0.85f, 56, 242, 140, 250);

        // 3: TOOL_STACK (\uE053) - golden stacked isometric slice layers + expand chevron
        int ox3 = cell * 3;
        int[][] bottomLayer = {{11, 17}, {21, 21}, {11, 25}, {1, 21}};
        int[][] midLayer    = {{11, 12}, {21, 16}, {11, 20}, {1, 16}};
        int[][] topLayer    = {{11, 7},  {21, 11}, {11, 15}, {1, 11}};
        drawPolygon(rgba, w, ox3, cell, bottomLayer, 180, 112, 18, 255);
        drawPolygon(rgba, w, ox3, cell, midLayer, 235, 162, 32, 255);
        drawPolygon(rgba, w, ox3, cell, topLayer, 255, 206, 84, 255);
        // Subtle crisp highlight on top slab rim
        drawSegment(rgba, w, ox3, cell, 1.5f, 11.0f, 11.0f, 7.2f, 0.7f, 255, 244, 196, 230);
        drawSegment(rgba, w, ox3, cell, 11.0f, 7.2f, 20.5f, 11.0f, 0.7f, 255, 244, 196, 210);
        // Upward expand chevron at top-right
        drawSegment(rgba, w, ox3, cell, 17.5f, 6.5f, 20.8f, 3.2f, 1.15f, 255, 230, 140, 255);
        drawSegment(rgba, w, ox3, cell, 20.8f, 3.2f, 24.0f, 6.5f, 1.15f, 255, 230, 140, 255);

        // 4: TOOL_INSPECT (\uE054) - pale-blue magnifying loupe with inner crosshair reticle
        int ox4 = cell * 4;
        float lx = 10.5f;
        float ly = 11.0f;
        // Handle extending down-right
        drawSegment(rgba, w, ox4, cell, 15.8f, 16.5f, 22.0f, 23.0f, 2.3f, 148, 163, 184, 255);
        drawSegment(rgba, w, ox4, cell, 15.5f, 16.1f, 21.3f, 22.2f, 0.8f, 226, 232, 240, 220);
        // Dark translucent lens fill + pale-blue ring
        drawCircle(rgba, w, ox4, cell, lx, ly, 6.6f, 15, 29, 48, 185);
        for (int y = 0; y < cell; y++) {
            for (int x = 0; x < 26; x++) {
                float r = (float) Math.hypot((x + 0.5f) - lx, (y + 0.5f) - ly);
                float ring = clamp01(1.8f - Math.abs(r - 7.1f));
                if (ring > 0.02f) {
                    blendPixel(rgba, w, ox4 + x, y, 186, 230, 253, clampByte(255.0f * ring));
                }
            }
        }
        // Crisp inner crosshair reticle
        drawSegment(rgba, w, ox4, cell, lx - 4.0f, ly, lx - 1.3f, ly, 0.65f, 224, 242, 254, 250);
        drawSegment(rgba, w, ox4, cell, lx + 1.3f, ly, lx + 4.0f, ly, 0.65f, 224, 242, 254, 250);
        drawSegment(rgba, w, ox4, cell, lx, ly - 4.0f, lx, ly - 1.3f, 0.65f, 224, 242, 254, 250);
        drawSegment(rgba, w, ox4, cell, lx, ly + 1.3f, lx, ly + 4.0f, 0.65f, 224, 242, 254, 250);
        drawCircle(rgba, w, ox4, cell, lx, ly, 0.9f, 255, 255, 255, 255);

        // 5: TOOL_EQ_ON (\uE055) - twin aligned glowing emerald timing-wave pulses (0-skew)
        int ox5 = cell * 5;
        // Faint vertical 0-skew phase alignment reference line
        drawSegment(rgba, w, ox5, cell, 9.0f, 3.5f, 9.0f, 24.5f, 0.65f, 209, 250, 229, 130);
        drawSquareWave(rgba, w, ox5, cell, 9.5f, 9.0f, 16.5f, 56, 242, 140, 255, true);
        drawSquareWave(rgba, w, ox5, cell, 20.5f, 9.0f, 16.5f, 56, 242, 140, 255, true);

        // 6: TOOL_EQ_OFF (\uE056) - muted slate staggered timing-wave pulses (skewed)
        int ox6 = cell * 6;
        drawSquareWave(rgba, w, ox6, cell, 9.5f, 6.0f, 13.5f, 100, 116, 139, 225, false);
        drawSquareWave(rgba, w, ox6, cell, 20.5f, 12.0f, 19.5f, 71, 85, 105, 215, false);

        // Anchor col x=25 (actualGlyphWidth=26, scale=0.5 -> (int)(0.5 + 13) + 1 = 14 exact!)
        for (int i = 0; i < count; i++) {
            int ax = i * cell + 25;
            int idx = ((cell - 1) * w + ax) * 4;
            if ((rgba[idx + 3] & 0xFF) == 0) {
                setPixel(rgba, w, ax, cell - 1, 255, 255, 255, 1);
            }
            for (int y = 0; y < cell; y++) {
                setPixel(rgba, w, i * cell + 26, y, 0, 0, 0, 0);
                setPixel(rgba, w, i * cell + 27, y, 0, 0, 0, 0);
            }
        }
        return encodePng(w, h, rgba);
    }

    private static void drawSquareWave(
            byte[] rgba, int stride, int ox, int cell,
            float baseY, float riseX, float fallX,
            int r, int g, int b, int a, boolean highlightTop
    ) {
        float topY = baseY - 5.0f;
        drawSegment(rgba, stride, ox, cell, 2.5f, baseY, riseX, baseY, 1.0f, r, g, b, a);
        drawSegment(rgba, stride, ox, cell, riseX, baseY, riseX, topY, 1.0f, r, g, b, a);
        drawSegment(rgba, stride, ox, cell, riseX, topY, fallX, topY, 1.05f,
                highlightTop ? 209 : r, highlightTop ? 255 : g, highlightTop ? 232 : b, a);
        drawSegment(rgba, stride, ox, cell, fallX, topY, fallX, baseY, 1.0f, r, g, b, a);
        drawSegment(rgba, stride, ox, cell, fallX, baseY, 23.0f, baseY, 1.0f, r, g, b, a);
    }

    // -------------------------------------------------------------------------
    // Geometry & PNG Encoding Helpers
    // -------------------------------------------------------------------------

    private static float roundedRectSdf(float px, float py, float w, float h, float r) {
        float hx = w * 0.5f;
        float hy = h * 0.5f;
        float qx = Math.abs(px - hx) - (hx - r);
        float qy = Math.abs(py - hy) - (hy - r);
        float outDist = (float) Math.hypot(Math.max(qx, 0.0f), Math.max(qy, 0.0f));
        float inDist = Math.min(Math.max(qx, qy), 0.0f);
        return outDist + inDist - r;
    }

    private static void drawRoundedBox(
            byte[] rgba, int stride, int bx, int by, int bw, int bh, float r,
            int cr, int cg, int cb, int ca
    ) {
        for (int y = 0; y < bh; y++) {
            for (int x = 0; x < bw; x++) {
                float d = roundedRectSdf(x + 0.5f, y + 0.5f, bw, bh, r);
                if (d <= 0.5f) {
                    setPixel(rgba, stride, bx + x, by + y, cr, cg, cb, clampByte(ca * clamp01(0.5f - d)));
                }
            }
        }
    }

    private static void drawPolygon(
            byte[] rgba, int stride, int ox, int cell, int[][] pts,
            int cr, int cg, int cb, int ca
    ) {
        for (int y = 0; y < cell; y++) {
            for (int x = 0; x < cell; x++) {
                int hits = 0;
                for (int sy = 0; sy < 4; sy++) {
                    float py = y + (sy + 0.5f) * 0.25f;
                    for (int sx = 0; sx < 4; sx++) {
                        float px = x + (sx + 0.5f) * 0.25f;
                        if (pointInPoly(px, py, pts)) {
                            hits++;
                        }
                    }
                }
                if (hits > 0) {
                    setPixel(rgba, stride, ox + x, y, cr, cg, cb, clampByte(ca * (hits / 16.0f)));
                }
            }
        }
    }

    private static boolean pointInPoly(float px, float py, int[][] pts) {
        boolean inside = false;
        for (int i = 0, j = pts.length - 1; i < pts.length; j = i++) {
            float xi = pts[i][0], yi = pts[i][1];
            float xj = pts[j][0], yj = pts[j][1];
            boolean intersect = ((yi > py) != (yj > py))
                    && (px < (xj - xi) * (py - yi) / (yj - yi + 1e-6f) + xi);
            if (intersect) {
                inside = !inside;
            }
        }
        return inside;
    }

    private static void drawCircle(
            byte[] rgba, int stride, int ox, int cell,
            float cx, float cy, float radius,
            int cr, int cg, int cb, int ca
    ) {
        int minX = Math.max(0, (int) Math.floor(cx - radius - 1.5f));
        int maxX = Math.min(cell - 1, (int) Math.ceil(cx + radius + 1.5f));
        int minY = Math.max(0, (int) Math.floor(cy - radius - 1.5f));
        int maxY = Math.min(cell - 1, (int) Math.ceil(cy + radius + 1.5f));
        for (int y = minY; y <= maxY; y++) {
            for (int x = minX; x <= maxX; x++) {
                float d = (float) Math.hypot((x + 0.5f) - cx, (y + 0.5f) - cy) - radius;
                float cov = clamp01(0.5f - d);
                if (cov > 0.0f) {
                    blendPixel(rgba, stride, ox + x, y, cr, cg, cb, clampByte(ca * cov));
                }
            }
        }
    }

    private static void drawSegment(
            byte[] rgba, int stride, int ox, int cell,
            float x0, float y0, float x1, float y1, float halfWidth,
            int cr, int cg, int cb, int ca
    ) {
        float vx = x1 - x0;
        float vy = y1 - y0;
        float lenSq = vx * vx + vy * vy;
        int minX = Math.max(0, (int) Math.floor(Math.min(x0, x1) - halfWidth - 1.5f));
        int maxX = Math.min(cell - 1, (int) Math.ceil(Math.max(x0, x1) + halfWidth + 1.5f));
        int minY = Math.max(0, (int) Math.floor(Math.min(y0, y1) - halfWidth - 1.5f));
        int maxY = Math.min(cell - 1, (int) Math.ceil(Math.max(y0, y1) + halfWidth + 1.5f));
        for (int y = minY; y <= maxY; y++) {
            for (int x = minX; x <= maxX; x++) {
                float px = x + 0.5f;
                float py = y + 0.5f;
                float t = (lenSq < 1e-6f) ? 0.0f : clamp01(((px - x0) * vx + (py - y0) * vy) / lenSq);
                float dist = (float) Math.hypot(px - (x0 + vx * t), py - (y0 + vy * t));
                float cov = clamp01(0.5f - (dist - halfWidth));
                if (cov > 0.0f) {
                    blendPixel(rgba, stride, ox + x, y, cr, cg, cb, clampByte(ca * cov));
                }
            }
        }
    }

    private static void blendPixel(byte[] rgba, int w, int x, int y, int r, int g, int b, int a) {
        if (a <= 0) {
            return;
        }
        int idx = (y * w + x) * 4;
        float sa = a / 255.0f;
        float da = (rgba[idx + 3] & 0xFF) / 255.0f;
        float outA = sa + da * (1.0f - sa);
        if (outA <= 1e-5f) {
            return;
        }
        float outR = (r * sa + (rgba[idx] & 0xFF) * da * (1.0f - sa)) / outA;
        float outG = (g * sa + (rgba[idx + 1] & 0xFF) * da * (1.0f - sa)) / outA;
        float outB = (b * sa + (rgba[idx + 2] & 0xFF) * da * (1.0f - sa)) / outA;
        rgba[idx] = (byte) clampByte(outR);
        rgba[idx + 1] = (byte) clampByte(outG);
        rgba[idx + 2] = (byte) clampByte(outB);
        rgba[idx + 3] = (byte) clampByte(outA * 255.0f);
    }

    private static void setPixel(byte[] rgba, int w, int x, int y, int r, int g, int b, int a) {
        int idx = (y * w + x) * 4;
        rgba[idx] = (byte) r;
        rgba[idx + 1] = (byte) g;
        rgba[idx + 2] = (byte) b;
        rgba[idx + 3] = (byte) a;
    }

    private static float clamp01(float v) {
        return Math.max(0.0f, Math.min(1.0f, v));
    }

    private static float lerp(float a, float b, float t) {
        return a + (b - a) * t;
    }

    private static int clampByte(float v) {
        return Math.max(0, Math.min(255, Math.round(v)));
    }

    static byte[] encodePng(int w, int h, byte[] rgba) throws IOException {
        byte[] raw = new byte[(1 + w * 4) * h];
        for (int y = 0; y < h; y++) {
            int dstRow = y * (1 + w * 4);
            raw[dstRow] = 0;
            System.arraycopy(rgba, y * w * 4, raw, dstRow + 1, w * 4);
        }
        Deflater def = new Deflater(Deflater.BEST_COMPRESSION);
        def.setInput(raw);
        def.finish();
        ByteArrayOutputStream compressed = new ByteArrayOutputStream(raw.length / 4);
        byte[] buf = new byte[1024];
        while (!def.finished()) {
            int n = def.deflate(buf);
            compressed.write(buf, 0, n);
        }
        def.end();

        ByteArrayOutputStream png = new ByteArrayOutputStream(compressed.size() + 64);
        png.write(new byte[]{(byte) 0x89, 'P', 'N', 'G', 0x0D, 0x0A, 0x1A, 0x0A});
        byte[] ihdr = new byte[13];
        writeInt(ihdr, 0, w);
        writeInt(ihdr, 4, h);
        ihdr[8] = 8;
        ihdr[9] = 6;
        writeChunk(png, "IHDR", ihdr);
        writeChunk(png, "IDAT", compressed.toByteArray());
        writeChunk(png, "IEND", new byte[0]);
        return png.toByteArray();
    }

    private static void writeInt(byte[] b, int off, int v) {
        b[off] = (byte) (v >>> 24);
        b[off + 1] = (byte) (v >>> 16);
        b[off + 2] = (byte) (v >>> 8);
        b[off + 3] = (byte) v;
    }

    private static void writeChunk(ByteArrayOutputStream out, String type, byte[] data) throws IOException {
        byte[] len = new byte[4];
        writeInt(len, 0, data.length);
        byte[] t = type.getBytes(StandardCharsets.US_ASCII);
        CRC32 crc = new CRC32();
        crc.update(t);
        crc.update(data);
        byte[] crcBytes = new byte[4];
        writeInt(crcBytes, 0, (int) crc.getValue());
        out.write(len);
        out.write(t);
        out.write(data);
        out.write(crcBytes);
    }
}
