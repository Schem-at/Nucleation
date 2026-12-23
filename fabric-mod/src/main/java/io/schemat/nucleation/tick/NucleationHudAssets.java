package io.schemat.nucleation.tick;

import net.minecraft.network.chat.FontDescription;
import net.minecraft.resources.Identifier;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.util.Map;
import java.util.zip.CRC32;
import java.util.zip.Deflater;

/**
 * Procedurally generates 2x HiDPI RGBA HUD sprites and custom bitmap/space font
 * definitions bundled directly into Nucleation's server-side resource pack.
 *
 * <p>Renders a crisp, 182px-wide obsidian-glass cockpit bar right above the
 * player's hotbar (matching the Minecraft hotbar width 1:1) featuring:
 * <ul>
 *   <li>Translucent dark-glass chamfered capsule with specular sheen &amp; divider</li>
 *   <li>Dynamically tintable neon rim &amp; left status stripe</li>
 *   <li>6 custom 2x HiDPI status icons (bolt, pause, warp, slow-mo, warning, rec LED)</li>
 *   <li>Live 12-bar scrolling TPS/health oscilloscope waveform inside a recessed scope bay</li>
 * </ul>
 */
public final class NucleationHudAssets {
    public static final Identifier HUD_FONT_ID =
            Identifier.fromNamespaceAndPath("nucleation", "hud");
    public static final FontDescription HUD_FONT =
            new FontDescription.Resource(HUD_FONT_ID);

    /** Total capsule GUI width in pixels (matches vanilla 182px hotbar 1:1). */
    public static final int CAPSULE_WIDTH = 182;

    // Backdrop & tintable rim (362x36 @ 2x HiDPI -> height 18, ascent 12, advance 182)
    public static final String GLYPH_BG = "\uE001";
    public static final String GLYPH_RIM = "\uE002";

    // 2x HiDPI status icons (20x20 each -> height 10, ascent 8, advance 10)
    public static final String ICON_BOLT = "\uE010";
    public static final String ICON_PAUSE = "\uE011";
    public static final String ICON_WARP = "\uE012";
    public static final String ICON_SLOW = "\uE013";
    public static final String ICON_WARN = "\uE014";
    public static final String ICON_REC = "\uE015";
    public static final int ICON_ADVANCE = 10;

    // 11 oscilloscope bar levels 0..10 (4x20 each @ 2x HiDPI -> height 10, ascent 8, advance 3)
    public static final char BAR_BASE = '\uE020';
    public static final int BAR_LEVELS = 11; // 0..10
    public static final int BAR_ADVANCE = 3;
    public static final int SCOPE_BAR_COUNT = 12;

    // Binary negative/positive pixel advance codepoints (space provider)
    private static final char NEG_BASE = '\uE100'; // -1, -2, -4, -8, -16, -32, -64, -128, -256
    private static final char POS_BASE = '\uE110'; // +1, +2, +4, +8, +16, +32, +64, +128, +256
    private static final int SHIFT_BITS = 9;

    private NucleationHudAssets() {}

    /** Returns the custom space-font string advancing the cursor by {@code px} GUI pixels (negative or positive). */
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

    /** Returns the oscilloscope bar glyph for level {@code 0..10}. */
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
        files.put("assets/nucleation/textures/font/hud_bg.png", buildCapsuleBgPng());
        files.put("assets/nucleation/textures/font/hud_rim.png", buildCapsuleRimPng());
        files.put("assets/nucleation/textures/font/hud_icons.png", buildIconsPng());
        files.put("assets/nucleation/textures/font/hud_bars.png", buildBarsPng());
    }

    private static String buildHudFontJson() {
        StringBuilder sb = new StringBuilder(1024);
        sb.append("{\n  \"providers\": [\n");

        // 1. Space advances (negative + positive powers of 2)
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

        // 2. Obsidian-glass capsule backdrop (362x36 -> height 18, ascent 12 -> advance 182px)
        sb.append("""
                    {
                      "type": "bitmap",
                      "file": "nucleation:font/hud_bg.png",
                      "height": 18,
                      "ascent": 12,
                      "chars": ["\\ue001"]
                    },
                    {
                      "type": "bitmap",
                      "file": "nucleation:font/hud_rim.png",
                      "height": 18,
                      "ascent": 12,
                      "chars": ["\\ue002"]
                    },
                    {
                      "type": "bitmap",
                      "file": "nucleation:font/hud_icons.png",
                      "height": 10,
                      "ascent": 8,
                      "chars": ["\\ue010\\ue011\\ue012\\ue013\\ue014\\ue015"]
                    },
                    {
                      "type": "bitmap",
                      "file": "nucleation:font/hud_bars.png",
                      "height": 10,
                      "ascent": 8,
                      "chars": ["\\ue020\\ue021\\ue022\\ue023\\ue024\\ue025\\ue026\\ue027\\ue028\\ue029\\ue02a"]
                    }
                  ]
                }
                """);
        return sb.toString();
    }

    // -------------------------------------------------------------------------
    // Procedural 2x HiDPI RGBA Texture Generators (zero AWT dependency)
    // -------------------------------------------------------------------------

    /**
     * 362x36 translucent dark obsidian-glass capsule with chamfered corners,
     * subtle top specular sheen, vertical frosted divider at x=264, and a
     * recessed live oscilloscope bay (x=270..354, y=6..30) with faint gridlines.
     */
    private static byte[] buildCapsuleBgPng() throws IOException {
        final int w = 362;
        final int h = 36;
        final float radius = 6.0f;
        byte[] rgba = new byte[w * h * 4];

        for (int y = 0; y < h; y++) {
            float yf = y / (float) (h - 1);
            for (int x = 0; x < w; x++) {
                float d = roundedRectSdf(x + 0.5f, y + 0.5f, w, h, radius);
                if (d > 0.5f) {
                    continue;
                }
                float cov = clamp01(0.5f - d);

                // Base obsidian-navy gradient
                float r = lerp(12.0f, 6.0f, yf);
                float g = lerp(17.0f, 9.0f, yf);
                float b = lerp(29.0f, 17.0f, yf);
                float a = 216.0f * cov;

                // Subtle top glass specular highlight
                if (y >= 2 && y <= 5 && x >= 6 && x < w - 6) {
                    float sheen = (y <= 3 ? 28.0f : 12.0f);
                    r += sheen;
                    g += sheen * 1.1f;
                    b += sheen * 1.35f;
                }

                // Crisp vertical frosted divider between telemetry and scope bay (x = 132 GUI px -> 264 HiDPI)
                if ((x == 264 || x == 265) && y >= 7 && y <= h - 8) {
                    r = 110.0f;
                    g = 140.0f;
                    b = 175.0f;
                    a = 90.0f * cov;
                }

                // Recessed dark oscilloscope bay (x = 270..354, y = 6..30)
                if (x >= 270 && x <= 354 && y >= 6 && y <= 30) {
                    float sd = roundedRectSdf(x - 270 + 0.5f, y - 6 + 0.5f, 85, 25, 3.0f);
                    if (sd <= 0.0f) {
                        r = 4.0f;
                        g = 7.0f;
                        b = 13.0f;
                        a = 235.0f * cov;
                        // Faint horizontal scope reference lines (100% top, 50% mid, 0% baseline)
                        if (y == 9 || y == 18 || y == 27) {
                            if ((x & 3) < 2) {
                                r = 40.0f;
                                g = 85.0f;
                                b = 115.0f;
                            }
                        }
                    }
                }

                setPixel(rgba, w, x, y, clampByte(r), clampByte(g), clampByte(b), clampByte(a));
            }
        }
        return encodePng(w, h, rgba);
    }

    /**
     * 362x36 pure-white alpha overlay tinted dynamically via Component TextColor:
     * outer neon border, soft inner edge bloom, and bright left status accent bar.
     */
    private static byte[] buildCapsuleRimPng() throws IOException {
        final int w = 362;
        final int h = 36;
        final float radius = 6.0f;
        byte[] rgba = new byte[w * h * 4];

        for (int y = 0; y < h; y++) {
            for (int x = 0; x < w; x++) {
                float d = roundedRectSdf(x + 0.5f, y + 0.5f, w, h, radius);
                if (d > 0.5f) {
                    continue;
                }
                float cov = clamp01(0.5f - d);
                float alpha = 0.0f;

                // Crisp 1.5px HiDPI outer neon rim
                if (d >= -2.0f) {
                    float edge = clamp01((d + 2.0f) / 1.6f);
                    alpha = Math.max(alpha, 195.0f * edge * cov);
                } else if (d >= -5.5f) {
                    // Subtle inner bloom halo
                    float bloom = clamp01(1.0f - (-d - 2.0f) / 3.5f);
                    alpha = Math.max(alpha, 34.0f * bloom * bloom * cov);
                }

                // Bright vertical left status power-stripe (x = 4..7, y = 7..28)
                if (x >= 4 && x <= 7 && y >= 7 && y <= 28) {
                    float barD = roundedRectSdf(x - 4 + 0.5f, y - 7 + 0.5f, 4, 22, 1.5f);
                    if (barD <= 0.5f) {
                        alpha = Math.max(alpha, 245.0f * clamp01(0.5f - barD));
                    }
                }

                // Subtle scope bay border accent
                if (x >= 269 && x <= 355 && y >= 5 && y <= 31) {
                    float sd = roundedRectSdf(x - 269 + 0.5f, y - 5 + 0.5f, 87, 27, 3.5f);
                    if (sd <= 0.5f && sd >= -1.4f) {
                        alpha = Math.max(alpha, 72.0f * clamp01(0.5f - sd));
                    }
                }

                if (alpha >= 1.0f) {
                    setPixel(rgba, w, x, y, 255, 255, 255, clampByte(alpha));
                }
            }
        }
        return encodePng(w, h, rgba);
    }

    /**
     * 6 crisp 20x20 2x HiDPI status icons (total 120x20, height 10 -> scale 0.5).
     * Every cell anchors column x=17 so actualGlyphWidth=18 -> exact advance=10px.
     */
    private static byte[] buildIconsPng() throws IOException {
        final int cell = 20;
        final int count = 6;
        final int w = cell * count;
        final int h = cell;
        byte[] rgba = new byte[w * h * 4];

        // 0: Sharp Nucleation Lightning Bolt (\uE010)
        int[][] boltPoly = {
                {11, 2}, {4, 11}, {9, 11}, {7, 18}, {15, 9}, {10, 9}
        };
        drawPolygon(rgba, w, 0, boltPoly, 255, 255, 255, 255);

        // 1: Rounded Pause Bars (\uE011)
        drawRoundedBox(rgba, w, cell + 4, 3, 4, 14, 1.5f, 255, 255, 255, 255);
        drawRoundedBox(rgba, w, cell + 11, 3, 4, 14, 1.5f, 255, 255, 255, 255);

        // 2: Double Warp Fast-Forward Chevrons (\uE012)
        int[][] tri1 = {{3, 4}, {10, 10}, {3, 16}};
        int[][] tri2 = {{10, 4}, {17, 10}, {10, 16}};
        drawPolygon(rgba, w, cell * 2, tri1, 255, 255, 255, 255);
        drawPolygon(rgba, w, cell * 2, tri2, 255, 255, 255, 255);

        // 3: Slow-Mo Clock Dial (\uE013)
        int ox3 = cell * 3;
        for (int y = 0; y < cell; y++) {
            for (int x = 0; x < cell; x++) {
                float dx = (x + 0.5f) - 9.5f;
                float dy = (y + 0.5f) - 10.0f;
                float r = (float) Math.hypot(dx, dy);
                float ring = clamp01(1.3f - Math.abs(r - 6.8f));
                float alpha = ring * 245.0f;
                // Clock hands (12 o'clock + 4 o'clock)
                if (x >= 9 && x <= 10 && y >= 5 && y <= 10) {
                    alpha = 255.0f;
                }
                if (y >= 9 && y <= 10 && x >= 9 && x <= 13) {
                    alpha = 255.0f;
                }
                if (alpha >= 2.0f) {
                    setPixel(rgba, w, ox3 + x, y, 255, 255, 255, clampByte(alpha));
                }
            }
        }

        // 4: Warning Triangle + ! (\uE014)
        int ox4 = cell * 4;
        int[][] warnTri = {{9, 2}, {2, 17}, {17, 17}};
        drawPolygon(rgba, w, ox4, warnTri, 255, 255, 255, 255);
        // Punch out exclamation mark inside triangle
        for (int y = 7; y <= 12; y++) {
            setPixel(rgba, w, ox4 + 9, y, 20, 20, 25, 240);
            setPixel(rgba, w, ox4 + 10, y, 20, 20, 25, 240);
        }
        for (int y = 14; y <= 15; y++) {
            setPixel(rgba, w, ox4 + 9, y, 20, 20, 25, 240);
            setPixel(rgba, w, ox4 + 10, y, 20, 20, 25, 240);
        }

        // 5: Glowing Recording LED Dot (\uE015)
        int ox5 = cell * 5;
        for (int y = 0; y < cell; y++) {
            for (int x = 0; x < cell; x++) {
                float r = (float) Math.hypot((x + 0.5f) - 9.5f, (y + 0.5f) - 10.0f);
                if (r <= 4.2f) {
                    setPixel(rgba, w, ox5 + x, y, 255, 255, 255, 255);
                } else if (r <= 7.8f) {
                    float glow = clamp01(1.0f - (r - 4.2f) / 3.6f);
                    setPixel(rgba, w, ox5 + x, y, 255, 255, 255, clampByte(glow * glow * 130.0f));
                }
            }
        }

        // Anchor column x=17 in every cell with invisible alpha=1 so every icon has exact advance = 10px!
        for (int i = 0; i < count; i++) {
            int ax = i * cell + 17;
            int idx = ((cell - 1) * w + ax) * 4;
            if ((rgba[idx + 3] & 0xFF) == 0) {
                setPixel(rgba, w, ax, cell - 1, 255, 255, 255, 1);
            }
        }
        return encodePng(w, h, rgba);
    }

    /**
     * 11 crisp 4x20 2x HiDPI oscilloscope bar glyphs (levels 0..10, height 10 -> scale 0.5).
     * Every level fills columns x=0..3 so actualGlyphWidth=4 -> exact advance=3px (2px bar + 1px gap).
     */
    private static byte[] buildBarsPng() throws IOException {
        final int cellW = 4;
        final int cellH = 20;
        final int w = cellW * BAR_LEVELS;
        final int h = cellH;
        byte[] rgba = new byte[w * h * 4];

        for (int lvl = 0; lvl < BAR_LEVELS; lvl++) {
            int ox = lvl * cellW;
            // Level 0 = subtle dim baseline tick (2 HiDPI px tall); levels 1..10 = 2..18 HiDPI px tall
            int barH = (lvl == 0) ? 2 : Math.min(18, 2 + lvl * 16 / 10);
            int topY = 18 - barH;
            int botY = 18;
            for (int y = topY; y < botY; y++) {
                float t = (botY - topY <= 1) ? 0.0f : (y - topY) / (float) (botY - topY - 1);
                int alpha;
                if (lvl == 0) {
                    alpha = 65;
                } else if (y < topY + 2) {
                    alpha = 255; // Crisp bright neon peak cap
                } else {
                    alpha = clampByte(lerp(225.0f, 115.0f, t));
                }
                for (int x = 0; x < cellW; x++) {
                    setPixel(rgba, w, ox + x, y, 255, 255, 255, alpha);
                }
            }
        }
        return encodePng(w, h, rgba);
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
            byte[] rgba, int stride, int ox, int[][] pts,
            int cr, int cg, int cb, int ca
    ) {
        // 4x4 supersampled anti-aliased polygon rasterizer
        for (int y = 0; y < 20; y++) {
            for (int x = 0; x < 20; x++) {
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
            raw[dstRow] = 0; // Filter: None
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
        ihdr[8] = 8; // bit depth
        ihdr[9] = 6; // RGBA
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
